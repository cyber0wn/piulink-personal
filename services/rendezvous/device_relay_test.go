package main

import (
	"bytes"
	"encoding/binary"
	"encoding/hex"
	"encoding/json"
	"io"
	"net"
	"net/http/httptest"
	"strings"
	"testing"
	"time"
)

/**
 * TestDeviceIDAndDualPasswordAuth 验证 9 位设备 ID 注册、固定密码/临时密码双模式解析及防爆破限流
 * 参数：t - Go 测试上下文
 */
func TestDeviceIDAndDualPasswordAuth(t *testing.T) {
	now := time.Now()
	d := &directory{
		rooms:   map[string]entry{},
		now:     func() time.Time { return now },
		devices: newDeviceRegistry(),
	}
	owner := strings.Repeat("c", 64)
	hostID := "12345678-1234-4234-8234-123456789abc"
	deviceID := "384912605"
	fixedPwd := "MyPermanent#2026"
	tempPwd := "849201"

	// 1. Host 使用固定密码和临时密码摘要注册 9 位设备 ID
	regBody, _ := json.Marshal(deviceRegisterRequest{
		DeviceID:      "384 912 605",
		HostID:        hostID,
		Addresses:     []string{"192.168.10.5"},
		FixedVerifier: computePasswordVerifier(deviceID, "fixed", fixedPwd),
		TempVerifier:  computePasswordVerifier(deviceID, "temp", tempPwd),
	})
	regReq := httptest.NewRequest("POST", prefix+"v1/device/register", bytes.NewReader(regBody))
	regReq.Header.Set("Authorization", "Bearer "+owner)
	regW := httptest.NewRecorder()
	d.ServeHTTP(regW, regReq)
	if regW.Code != 200 {
		t.Fatalf("device register failed: got %d", regW.Code)
	}
	var regResp map[string]any
	if err := json.Unmarshal(regW.Body.Bytes(), &regResp); err != nil || regResp["deviceId"] != deviceID {
		t.Fatalf("unexpected register response: %s", regW.Body.String())
	}

	// 2. 其他 Host 尝试抢占同一设备 ID 应返回 409
	otherReq := httptest.NewRequest("POST", prefix+"v1/device/register", bytes.NewReader(regBody))
	otherReq.Header.Set("Authorization", "Bearer "+strings.Repeat("d", 64))
	otherW := httptest.NewRecorder()
	d.ServeHTTP(otherW, otherReq)
	if otherW.Code != 409 {
		t.Fatalf("expected 409 conflict for hijacked device ID, got %d", otherW.Code)
	}

	// 3. 客户端使用固定密码解析设备 ID 应成功并标记 authMode=fixed
	resolve := func(pwd string, want int) deviceResolveResponse {
		t.Helper()
		payload, _ := json.Marshal(deviceResolveRequest{
			DeviceID:      "384-912-605",
			FixedVerifier: computePasswordVerifier(deviceID, "fixed", pwd),
			TempVerifier:  computePasswordVerifier(deviceID, "temp", pwd),
		})
		req := httptest.NewRequest("POST", prefix+"v1/device/resolve", bytes.NewReader(payload))
		req.Header.Set("X-PiuLink-Peer", "203.0.113.9")
		w := httptest.NewRecorder()
		d.ServeHTTP(w, req)
		if w.Code != want {
			t.Fatalf("resolve(%q): got %d, want %d", pwd, w.Code, want)
		}
		var out deviceResolveResponse
		if want == 200 {
			if err := json.Unmarshal(w.Body.Bytes(), &out); err != nil {
				t.Fatalf("decode resolve response: %v", err)
			}
		}
		return out
	}

	fixedOut := resolve(fixedPwd, 200)
	if fixedOut.AuthMode != "fixed" || fixedOut.HostID != hostID || fixedOut.AccessGrant == "" {
		t.Fatalf("unexpected fixed auth response: %+v", fixedOut)
	}

	// 4. 客户端使用临时密码解析设备 ID 应成功并标记 authMode=temp
	tempOut := resolve(tempPwd, 200)
	if tempOut.AuthMode != "temp" || tempOut.Room != roomKey(owner, hostID) {
		t.Fatalf("unexpected temp auth response: %+v", tempOut)
	}

	// 5. 错误密码连续重试达到阈值后触发 429 限流
	for i := 0; i < deviceFailLimit; i++ {
		resolve("wrong-password", 401)
	}
	resolve("wrong-password", 429)
}

/**
 * TestRelayTokenAndFrameBridge 验证 v3/relay 令牌签发、Host 指纹同步以及 TCP 中继双向密文帧透传
 * 参数：t - Go 测试上下文
 */
func TestRelayTokenAndFrameBridge(t *testing.T) {
	// 1. 启动本地随机端口中继监听器并配置对外通告地址
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("listen relay: %v", err)
	}
	defer ln.Close()
	rs := newRelayServer()
	rs.maxBytesSec = 0
	oldRelay := defaultRelay
	defaultRelay = rs
	defer func() { defaultRelay = oldRelay }()
	go rs.serveListener(ln)
	t.Setenv("PIULINK_RELAY_PUBLIC", ln.Addr().String())

	// 2. 构造进行中的会话并通过 v3/relay 分别以 Host 和 Source 身份领取中继令牌
	now := time.Now()
	callID := strings.Repeat("1", 32)
	srcTicket := strings.Repeat("a", 64)
	hostTicket := strings.Repeat("b", 64)
	hostFP := strings.Repeat("f", 64)
	state := punchState{
		calls: map[string]*call{
			callID: {
				room:    strings.Repeat("9", 64),
				expires: now.Add(time.Minute),
				tickets: [2]string{srcTicket, hostTicket},
			},
		},
		hosts: map[string]hostPoll{},
	}
	d := &directory{rooms: map[string]entry{}, now: func() time.Time { return now }}

	callRelay := func(ticket, fp string) map[string]any {
		t.Helper()
		body, _ := json.Marshal(map[string]any{"id": callID, "fingerprint": fp, "waitMs": 100})
		req := httptest.NewRequest("POST", prefix+"v3/relay", bytes.NewReader(body))
		w := httptest.NewRecorder()
		state.serveV3(w, req, ticket, d)
		if w.Code != 200 {
			t.Fatalf("v3/relay failed: got %d", w.Code)
		}
		var out map[string]any
		if err := json.Unmarshal(w.Body.Bytes(), &out); err != nil {
			t.Fatalf("decode relay reply: %v", err)
		}
		return out
	}

	hostReply := callRelay(hostTicket, hostFP)
	srcReply := callRelay(srcTicket, "")
	if srcReply["hostFingerprint"] != hostFP {
		t.Fatalf("source did not receive host fingerprint: %+v", srcReply)
	}

	// 3. 双端分别连接 TCP 中继并发送 69 字节握手头
	dialAndHandshake := func(role byte, tokenHex string) net.Conn {
		t.Helper()
		conn, err := net.Dial("tcp", ln.Addr().String())
		if err != nil {
			t.Fatalf("dial relay: %v", err)
		}
		tok, _ := hex.DecodeString(tokenHex)
		var hdr [relayHandshakeLen]byte
		copy(hdr[0:4], relayMagic[:])
		hdr[4] = role
		copy(hdr[5:37], []byte(callID))
		copy(hdr[37:69], tok)
		if _, err := conn.Write(hdr[:]); err != nil {
			t.Fatalf("write handshake: %v", err)
		}
		return conn
	}

	hostConn := dialAndHandshake(1, hostReply["relayToken"].(string))
	defer hostConn.Close()
	srcConn := dialAndHandshake(0, srcReply["relayToken"].(string))
	defer srcConn.Close()

	// 4. 验证双端均收到 0x00 就绪字节
	for _, pair := range []struct {
		name string
		c    net.Conn
	}{{"host", hostConn}, {"source", srcConn}} {
		var ack [1]byte
		_ = pair.c.SetReadDeadline(time.Now().Add(3 * time.Second))
		if _, err := io.ReadFull(pair.c, ack[:]); err != nil || ack[0] != 0x00 {
			t.Fatalf("%s handshake ack failed: err=%v byte=%v", pair.name, err, ack[0])
		}
	}

	// 5. 验证 Source -> Host 与 Host -> Source 双向长度前缀密文帧透传
	sendFrame := func(c net.Conn, payload []byte) {
		t.Helper()
		var l [2]byte
		binary.BigEndian.PutUint16(l[:], uint16(len(payload)))
		if _, err := c.Write(append(l[:], payload...)); err != nil {
			t.Fatalf("send frame: %v", err)
		}
	}
	recvFrame := func(c net.Conn) []byte {
		t.Helper()
		var l [2]byte
		_ = c.SetReadDeadline(time.Now().Add(3 * time.Second))
		if _, err := io.ReadFull(c, l[:]); err != nil {
			t.Fatalf("recv len: %v", err)
		}
		buf := make([]byte, binary.BigEndian.Uint16(l[:]))
		if _, err := io.ReadFull(c, buf); err != nil {
			t.Fatalf("recv payload: %v", err)
		}
		return buf
	}

	msg1 := []byte("encrypted-quic-initial-packet")
	sendFrame(srcConn, msg1)
	if got := recvFrame(hostConn); !bytes.Equal(got, msg1) {
		t.Fatalf("host got %q, want %q", got, msg1)
	}

	msg2 := []byte("encrypted-video-fec-shard")
	sendFrame(hostConn, msg2)
	if got := recvFrame(srcConn); !bytes.Equal(got, msg2) {
		t.Fatalf("source got %q, want %q", got, msg2)
	}
}
