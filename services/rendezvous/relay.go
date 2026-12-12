package main

import (
	"crypto/subtle"
	"encoding/binary"
	"encoding/hex"
	"io"
	"log"
	"net"
	"os"
	"strconv"
	"strings"
	"sync"
	"time"
)

const (
	relayHandshakeLen  = 4 + 1 + 32 + 32
	relayMaxFrameBytes = 65535
	relayHandshakeWait = 10 * time.Second
	relayPairWait      = 20 * time.Second
	relayIdleTimeout   = 60 * time.Second
)

var relayMagic = [4]byte{'P', 'L', 'R', '1'}

type relayPermit struct {
	tokens  [2][32]byte
	expires time.Time
	conns   [2]net.Conn
	ready   [2]chan net.Conn
}

type relayServer struct {
	sync.Mutex
	permits     map[string]*relayPermit
	maxBytesSec int64
	now         func() time.Time
}

var defaultRelay = newRelayServer()

/**
 * newRelayServer 创建令牌中继服务器实例
 * 返回：按环境变量配置限速参数的 relayServer 指针
 */
func newRelayServer() *relayServer {
	return &relayServer{
		permits:     make(map[string]*relayPermit),
		maxBytesSec: relayMaxBytesPerSec(),
		now:         time.Now,
	}
}

/**
 * relayListenAddr 读取中继 TCP 监听地址配置
 * 返回：监听地址字符串，默认 ":5087"，返回空字符串表示禁用中继
 */
func relayListenAddr() string {
	raw := strings.TrimSpace(os.Getenv("PIULINK_RELAY_LISTEN"))
	if raw == "" {
		return ":5087"
	}
	if strings.EqualFold(raw, "off") || strings.EqualFold(raw, "disabled") {
		return ""
	}
	return raw
}

/**
 * relayPublicAddr 读取对外通告的中继地址（host:port）
 * 返回：对外可达的中继地址，未配置时返回空字符串
 */
func relayPublicAddr() string {
	return strings.TrimSpace(os.Getenv("PIULINK_RELAY_PUBLIC"))
}

/**
 * relayMaxBytesPerSec 读取单方向中继限速（单位字节/秒）
 * 返回：每秒允许的最大字节数，0 表示不限速（默认 20 Mbps）
 */
func relayMaxBytesPerSec() int64 {
	raw := strings.TrimSpace(os.Getenv("PIULINK_RELAY_MAX_MBPS"))
	if raw == "" {
		return 20 * 1000 * 1000 / 8
	}
	mbps, err := strconv.ParseInt(raw, 10, 64)
	if err != nil || mbps <= 0 {
		return 0
	}
	return mbps * 1000 * 1000 / 8
}

/**
 * registerPermit 为指定会话登记或刷新双端一次性中继令牌
 * 参数：callID - 32 位十六进制会话 ID；sourceTokenHex - Source 端 64 位十六进制令牌；hostTokenHex - Host 端 64 位十六进制令牌；expires - 过期时间
 */
func (rs *relayServer) registerPermit(callID, sourceTokenHex, hostTokenHex string, expires time.Time) {
	// 1. 将十六进制令牌解码为定长 32 字节数组
	srcBytes, err1 := hex.DecodeString(sourceTokenHex)
	hostBytes, err2 := hex.DecodeString(hostTokenHex)
	if err1 != nil || err2 != nil || len(srcBytes) != 32 || len(hostBytes) != 32 {
		return
	}

	rs.Lock()
	defer rs.Unlock()
	now := rs.now()
	// 2. 清理已过期的孤立许可
	for id, p := range rs.permits {
		if !now.Before(p.expires) {
			for i := 0; i < 2; i++ {
				if p.conns[i] != nil {
					_ = p.conns[i].Close()
				}
			}
			delete(rs.permits, id)
		}
	}
	// 3. 若会话许可已存在则仅延长有效期，否则创建新许可
	if existing, ok := rs.permits[callID]; ok {
		if expires.After(existing.expires) {
			existing.expires = expires
		}
		return
	}
	p := &relayPermit{
		expires: expires,
		ready:   [2]chan net.Conn{make(chan net.Conn, 1), make(chan net.Conn, 1)},
	}
	copy(p.tokens[0][:], srcBytes)
	copy(p.tokens[1][:], hostBytes)
	rs.permits[callID] = p
}

/**
 * serveListener 在给定 TCP 监听器上循环接受并处理中继连接
 * 参数：ln - 已绑定的 TCP net.Listener
 */
func (rs *relayServer) serveListener(ln net.Listener) {
	for {
		conn, err := ln.Accept()
		if err != nil {
			return
		}
		go rs.handleConn(conn)
	}
}

/**
 * handleConn 处理单条中继 TCP 连接的握手、双端配对与双向帧转发
 * 参数：conn - 客户端或 Host 建立的 TCP 连接
 */
func (rs *relayServer) handleConn(conn net.Conn) {
	if tcp, ok := conn.(*net.TCPConn); ok {
		_ = tcp.SetNoDelay(true)
	}

	// 1. 读取 69 字节固定长度握手头
	_ = conn.SetDeadline(time.Now().Add(relayHandshakeWait))
	var hdr [relayHandshakeLen]byte
	if _, err := io.ReadFull(conn, hdr[:]); err != nil {
		_ = conn.Close()
		return
	}
	if hdr[0] != relayMagic[0] || hdr[1] != relayMagic[1] || hdr[2] != relayMagic[2] || hdr[3] != relayMagic[3] {
		_ = conn.Close()
		return
	}
	role := int(hdr[4])
	if role != 0 && role != 1 {
		_ = conn.Close()
		return
	}
	callID := string(hdr[5:37])
	token := hdr[37:69]

	// 2. 校验会话 ID 与对应角色的令牌
	rs.Lock()
	p, ok := rs.permits[callID]
	if !ok || !rs.now().Before(p.expires) || subtle.ConstantTimeCompare(p.tokens[role][:], token) != 1 {
		rs.Unlock()
		_, _ = conn.Write([]byte{0x01})
		_ = conn.Close()
		return
	}
	peerRole := 1 - role
	if p.conns[role] != nil {
		rs.Unlock()
		_, _ = conn.Write([]byte{0x02})
		_ = conn.Close()
		return
	}
	p.conns[role] = conn
	peerConn := p.conns[peerRole]
	if peerConn != nil {
		// 3. 后到的一端发现对端已在等待，通知对端并立即移除许可，开始桥接
		delete(rs.permits, callID)
		p.ready[peerRole] <- conn
		rs.Unlock()
		rs.bridgePair(conn, peerConn)
		return
	}
	waitCh := p.ready[role]
	rs.Unlock()

	// 4. 先到的一端阻塞等待对端加入或超时
	timer := time.NewTimer(relayPairWait)
	defer timer.Stop()
	select {
	case peer := <-waitCh:
		// 由后到的一端主导桥接，此处直接退出即可
		_ = peer
		return
	case <-timer.C:
		rs.Lock()
		if current, exists := rs.permits[callID]; exists && current == p && current.conns[role] == conn {
			delete(rs.permits, callID)
		}
		rs.Unlock()
		_, _ = conn.Write([]byte{0x03})
		_ = conn.Close()
	}
}

/**
 * bridgePair 在完成配对的两条连接间发送就绪字节并双向透传长度前缀密文帧
 * 参数：a - 一端连接；b - 另一端连接
 */
func (rs *relayServer) bridgePair(a, b net.Conn) {
	defer func() {
		_ = a.Close()
		_ = b.Close()
	}()

	// 1. 通知两端中继通道已就绪
	_ = a.SetDeadline(time.Now().Add(relayHandshakeWait))
	_ = b.SetDeadline(time.Now().Add(relayHandshakeWait))
	if _, err := a.Write([]byte{0x00}); err != nil {
		return
	}
	if _, err := b.Write([]byte{0x00}); err != nil {
		return
	}
	_ = a.SetDeadline(time.Time{})
	_ = b.SetDeadline(time.Time{})

	// 2. 启动双向帧转发协程，任意一端断开即关闭双向连接
	done := make(chan struct{}, 2)
	go func() {
		pumpRelayFrames(a, b, rs.maxBytesSec)
		done <- struct{}{}
	}()
	go func() {
		pumpRelayFrames(b, a, rs.maxBytesSec)
		done <- struct{}{}
	}()
	<-done
}

/**
 * pumpRelayFrames 按 [u16大端长度][载荷] 格式将密文帧从 src 转发到 dst，并支持平滑限速
 * 参数：src - 源连接；dst - 目标连接；maxBytesSec - 每秒最大字节数（0 表示不限速）
 */
func pumpRelayFrames(src, dst net.Conn, maxBytesSec int64) {
	var lenBuf [2]byte
	frameBuf := make([]byte, 2+relayMaxFrameBytes)
	windowStart := time.Now()
	var windowBytes int64

	for {
		// 1. 读取 2 字节大端帧长，带空闲超时保护
		_ = src.SetReadDeadline(time.Now().Add(relayIdleTimeout))
		if _, err := io.ReadFull(src, lenBuf[:]); err != nil {
			return
		}
		n := int(binary.BigEndian.Uint16(lenBuf[:]))
		if n == 0 {
			// 允许 0 长度保活帧直接转发
			_ = dst.SetWriteDeadline(time.Now().Add(relayIdleTimeout))
			if _, err := dst.Write(lenBuf[:]); err != nil {
				return
			}
			continue
		}

		// 2. 读取完整密文帧载荷并原样写出
		frameBuf[0] = lenBuf[0]
		frameBuf[1] = lenBuf[1]
		if _, err := io.ReadFull(src, frameBuf[2:2+n]); err != nil {
			return
		}
		_ = dst.SetWriteDeadline(time.Now().Add(relayIdleTimeout))
		if _, err := dst.Write(frameBuf[:2+n]); err != nil {
			return
		}

		// 3. 若启用了带宽限速，按令牌时间窗进行平滑节流
		if maxBytesSec > 0 {
			windowBytes += int64(2 + n)
			elapsed := time.Since(windowStart)
			expected := time.Duration(windowBytes * int64(time.Second) / maxBytesSec)
			if expected > elapsed {
				time.Sleep(expected - elapsed)
			}
			if elapsed > 2*time.Second {
				windowStart = time.Now()
				windowBytes = 0
			}
		}
	}
}

/**
 * startDefaultRelay 启动默认 TCP 中继监听（若配置允许）
 * 返回：启动的监听器（调用方可在退出时关闭）或 nil
 */
func startDefaultRelay() net.Listener {
	addr := relayListenAddr()
	if addr == "" {
		log.Printf("relay listener disabled by configuration")
		return nil
	}
	ln, err := net.Listen("tcp", addr)
	if err != nil {
		log.Printf("relay listener on %s failed: %v", addr, err)
		return nil
	}
	log.Printf("relay listening on %s (public=%q, maxBytesSec=%d)", ln.Addr().String(), relayPublicAddr(), defaultRelay.maxBytesSec)
	go defaultRelay.serveListener(ln)
	return ln
}
