// Invitation directory, bounded ICE signaling and a STUN Binding responder.
package main

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"io"
	"log"
	"net"
	"net/http"
	"net/netip"
	"os"
	"regexp"
	"strconv"
	"strings"
	"sync"
	"time"
)

var extraStunServers = parseExtraStun(os.Getenv("PIULINK_EXTRA_STUN"))

func parseExtraStun(raw string) []string {
	out := []string{}
	seen := map[string]bool{}
	for _, part := range strings.Split(raw, ",") {
		item := strings.TrimSpace(part)
		if item == "" || seen[item] {
			continue
		}
		host, portStr, err := net.SplitHostPort(item)
		if err != nil || host == "" {
			continue
		}
		port, err := strconv.Atoi(portStr)
		if err != nil || port < 1 || port > 65535 {
			continue
		}
		seen[item] = true
		out = append(out, item)
		if len(out) >= 4 {
			break
		}
	}
	return out
}

func stunAltPort() int {
	raw := strings.TrimSpace(os.Getenv("PIULINK_STUN_ALT_PORT"))
	if raw == "" {
		return 3479
	}
	port, err := strconv.Atoi(raw)
	if err != nil || port < 0 || port > 65535 {
		return 3479
	}
	return port
}

const prefix = "/piulink/"
const lease = 90 * time.Second
const maxRooms = 4096

var credential = regexp.MustCompile("^[0-9a-f]{64}$")
var uuid = regexp.MustCompile("^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")

type presence struct {
	HostID    string   `json:"hostId"`
	Addresses []string `json:"addresses"`
}
type entry struct {
	presence
	until time.Time
	peer  string
}
type directory struct {
	sync.Mutex
	rooms   map[string]entry
	now     func() time.Time
	devices *deviceRegistry
}

/**
 * deviceStore 返回懒加载的 9 位设备 ID 注册表实例
 * 返回：已初始化的 deviceRegistry 指针
 */
func (d *directory) deviceStore() *deviceRegistry {
	d.Lock()
	defer d.Unlock()
	if d.devices == nil {
		d.devices = newDeviceRegistry()
	}
	return d.devices
}

/**
 * httpListenAddr 读取 HTTP 信令服务监听地址配置
 * 返回：监听地址，默认 ":5086"
 */
func httpListenAddr() string {
	if raw := strings.TrimSpace(os.Getenv("PIULINK_HTTP_LISTEN")); raw != "" {
		return raw
	}
	return ":5086"
}

func roomKey(owner, hostID string) string {
	sum := sha256.Sum256([]byte(owner + "\n" + hostID))
	return hex.EncodeToString(sum[:])
}

/**
 * clientPeerIP 提取客户端真实 IP：优先读取反代注入的 X-PiuLink-Peer，纯 IP 直连时回退到 r.RemoteAddr
 * 参数：r - HTTP 请求
 * 返回：纯 IP 字符串（不含端口）
 */
func clientPeerIP(r *http.Request) string {
	if peer := strings.TrimSpace(r.Header.Get("X-PiuLink-Peer")); peer != "" {
		return peer
	}
	host, _, err := net.SplitHostPort(strings.TrimSpace(r.RemoteAddr))
	if err == nil && host != "" {
		return host
	}
	return strings.TrimSpace(r.RemoteAddr)
}

func candidate(value string) (string, bool) {
	ip, err := netip.ParseAddr(value)
	if err != nil || ip.Zone() != "" {
		return "", false
	}
	ip = ip.Unmap()
	return ip.String(), ip.IsGlobalUnicast() && !(ip.Is4() && ip.As4()[0] == 0)
}

func (d *directory) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Cache-Control", "no-store")
	w.Header().Set("Referrer-Policy", "no-referrer")
	// 1. 提供健康检查接口供 Docker HEALTHCHECK 探活
	if r.Method == "GET" && r.URL.Path == prefix+"health" {
		w.Header().Set("Content-Type", "application/json")
		relayAddr := relayPublicAddr()
		_ = json.NewEncoder(w).Encode(map[string]any{
			"status":       "ok",
			"relayEnabled": relayAddr != "",
			"relayAddr":    relayAddr,
		})
		return
	}
	if r.Method == "GET" && r.URL.Path == prefix+"join" {
		w.Header().Set("Content-Type", "text/plain; charset=utf-8")
		io.WriteString(w, "请在 PiuLink 客户端输入 9 位设备 ID 与密码发起连接。")
		return
	}
	if r.Method != "POST" || r.URL.RawQuery != "" {
		http.NotFound(w, r)
		return
	}
	// 2. 设备 ID + 密码解析接口无需 Bearer 凭据，直接通过密码摘要鉴权
	if r.URL.Path == prefix+"v1/device/resolve" {
		d.deviceStore().handleDeviceResolve(w, r, d)
		return
	}
	bearer, ok := strings.CutPrefix(r.Header.Get("Authorization"), "Bearer ")
	if !ok || !credential.MatchString(bearer) {
		w.WriteHeader(401)
		return
	}
	if r.URL.Path == prefix+"v1/device/register" {
		d.deviceStore().handleDeviceRegister(w, r, bearer, d)
		return
	}
	var p presence
	if strings.HasPrefix(r.URL.Path, prefix+"v2/") {
		punches.serve(w, r, bearer, d)
		return
	}
	if strings.HasPrefix(r.URL.Path, prefix+"v3/") {
		punches.serveV3(w, r, bearer, d)
		return
	}
	switch r.URL.Path {
	case prefix + "v1/publish":
		decoder := json.NewDecoder(http.MaxBytesReader(w, r.Body, 2048))
		decoder.DisallowUnknownFields()
		if decoder.Decode(&p) != nil || !errors.Is(decoder.Decode(new(any)), io.EOF) ||
			!uuid.MatchString(p.HostID) || len(p.Addresses) > 12 {
			w.WriteHeader(400)
			return
		}
		seen := map[string]bool{}
		addresses := []string{}
		for _, addr := range p.Addresses {
			ip, valid := candidate(addr)
			if !valid {
				w.WriteHeader(400)
				return
			}
			if !seen[ip] {
				seen[ip] = true
				addresses = append(addresses, ip)
			}
		}
		// 优先使用反代头，纯 IP 直连容器时回退到连接对端 IP
		peer := clientPeerIP(r)
		if ip, valid := candidate(peer); valid && !seen[ip] {
			addresses = append(addresses, ip)
		}
		if len(addresses) == 0 {
			w.WriteHeader(400)
			return
		}
		p.Addresses = addresses
		key := roomKey(bearer, p.HostID)
		d.Lock()
		defer d.Unlock()
		now := d.now()
		if previous, exists := d.rooms[key]; !exists || previous.peer != peer {
			count := 0
			for k, v := range d.rooms {
				if !now.Before(v.until) {
					delete(d.rooms, k)
				} else if v.peer == peer {
					count++
				}
			}
			if count >= 32 {
				w.WriteHeader(429)
				return
			}
			if len(d.rooms) >= maxRooms {
				w.WriteHeader(503)
				return
			}
		}
		d.rooms[key] = entry{p, now.Add(lease), peer}
		w.WriteHeader(204)
	case prefix + "v1/resolve":
		if r.ContentLength != 0 {
			w.WriteHeader(400)
			return
		}
		d.Lock()
		e, exists := d.rooms[bearer]
		if exists && !d.now().Before(e.until) {
			delete(d.rooms, bearer)
			exists = false
		}
		d.Unlock()
		if !exists {
			w.WriteHeader(404)
			return
		}
		w.Header().Set("Content-Type", "application/json")
		json.NewEncoder(w).Encode(e.presence)
	default:
		http.NotFound(w, r)
	}
}

func main() {
	if len(os.Args) == 2 && os.Args[1] == "--public-status-proxy" {
		log.Fatal(servePublicStatusProxy())
	}
	stun, err := net.ListenUDP("udp4", &net.UDPAddr{Port: 3478})
	if err != nil {
		log.Fatal(err)
	}
	defer stun.Close()
	go serveSTUN(stun)
	altPort := stunAltPort()
	if altPort > 0 && altPort != 3478 {
		if stunAlt, err := net.ListenUDP("udp4", &net.UDPAddr{Port: altPort}); err == nil {
			defer stunAlt.Close()
			go serveSTUN(stunAlt)
		} else {
			log.Printf("optional udp4 STUN alt port %d disabled: %v", altPort, err)
		}
	}
	ports := []int{3478}
	if altPort > 0 && altPort != 3478 {
		ports = append(ports, altPort)
	}
	for _, port := range ports {
		if stunV6, err := net.ListenUDP("udp6", &net.UDPAddr{Port: port}); err == nil {
			defer stunV6.Close()
			go serveSTUN(stunV6)
		} else {
			log.Printf("optional udp6 STUN port %d disabled: %v", port, err)
		}
	}
	if relayLn := startDefaultRelay(); relayLn != nil {
		defer relayLn.Close()
	}
	d := &directory{rooms: make(map[string]entry), now: time.Now, devices: newDeviceRegistry()}
	go func() {
		for now := range time.Tick(lease) {
			d.Lock()
			for k, v := range d.rooms {
				if !now.Before(v.until) {
					delete(d.rooms, k)
				}
			}
			d.Unlock()
			d.deviceStore().Lock()
			d.deviceStore().pruneLocked(now)
			d.deviceStore().Unlock()
		}
	}()
	listenAddr := httpListenAddr()
	log.Printf("rendezvous HTTP listening on %s", listenAddr)
	server := &http.Server{Addr: listenAddr, Handler: d, ReadTimeout: 4 * time.Second,
		ReadHeaderTimeout: 3 * time.Second, WriteTimeout: 12 * time.Second, IdleTimeout: 10 * time.Second, MaxHeaderBytes: 4096}
	log.Fatal(server.ListenAndServe())
}
