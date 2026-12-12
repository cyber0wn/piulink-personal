package main

import (
	"crypto/hmac"
	"crypto/rand"
	"crypto/sha256"
	"crypto/subtle"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"regexp"
	"strings"
	"sync"
	"time"
)

const (
	deviceMaxEntries      = 4096
	deviceFailWindow      = 5 * time.Minute
	deviceFailLimit       = 10
	deviceGrantValidity   = 2 * time.Minute
)

var (
	deviceIDPattern = regexp.MustCompile("^[1-9][0-9]{8}$")
	sha256HexPattern = regexp.MustCompile("^[0-9a-f]{64}$")
)

type deviceRegisterRequest struct {
	DeviceID      string   `json:"deviceId"`
	HostID        string   `json:"hostId"`
	Addresses     []string `json:"addresses"`
	HostKey       string   `json:"hostKey"`
	FixedVerifier string   `json:"fixedVerifier"`
	TempVerifier  string   `json:"tempVerifier"`
}

type deviceResolveRequest struct {
	DeviceID      string `json:"deviceId"`
	FixedVerifier string `json:"fixedVerifier"`
	TempVerifier  string `json:"tempVerifier"`
}

type deviceResolveResponse struct {
	DeviceID     string   `json:"deviceId"`
	Room         string   `json:"room"`
	HostID       string   `json:"hostId"`
	Addresses    []string `json:"addresses"`
	HostKey      string   `json:"hostKey,omitempty"`
	AuthMode     string   `json:"authMode"`
	AccessGrant  string   `json:"accessGrant"`
	RelayAddr    string   `json:"relayAddr,omitempty"`
	RelayEnabled bool     `json:"relayEnabled"`
}

type deviceEntry struct {
	deviceID      string
	owner         string
	room          string
	hostID        string
	addresses     []string
	hostKey       string
	fixedVerifier string
	tempVerifier  string
	until         time.Time
	peer          string
}

type failBucket struct {
	count int
	until time.Time
}

type deviceRegistry struct {
	sync.Mutex
	byID        map[string]deviceEntry
	failures    map[string]failBucket
	grantSecret []byte
}

/**
 * newDeviceRegistry 创建 9 位设备 ID 注册表实例
 * 返回：初始化完成且带有随机签发密钥的 deviceRegistry 指针
 */
func newDeviceRegistry() *deviceRegistry {
	// 1. 生成用于签发一次性免弹窗授权票据的随机密钥
	secret := make([]byte, 32)
	_, _ = rand.Read(secret)
	// 2. 初始化设备映射表与失败限流表
	return &deviceRegistry{
		byID:        make(map[string]deviceEntry),
		failures:    make(map[string]failBucket),
		grantSecret: secret,
	}
}

/**
 * deriveDeviceID 基于 Host 的 owner 凭据和 hostID 确定性派生 9 位数字设备 ID
 * 参数：owner - Host 登记凭据；hostID - Host 的 UUID
 * 返回：首位非零的 9 位数字字符串
 */
func deriveDeviceID(owner, hostID string) string {
	// 1. 计算 SHA-256 摘要
	sum := sha256.Sum256([]byte("piulink-device-id-v1\n" + owner + "\n" + hostID))
	// 2. 取前 8 字节映射到 [100000000, 999999999] 区间
	var num uint64
	for i := 0; i < 8; i++ {
		num = (num << 8) | uint64(sum[i])
	}
	id := 100000000 + (num % 900000000)
	return fmt.Sprintf("%09d", id)
}

/**
 * normalizeDeviceID 去除用户输入中的空格和短横线并校验 9 位设备 ID 格式
 * 参数：raw - 原始设备 ID 输入
 * 返回：规范化后的 9 位数字字符串与是否合法标志
 */
func normalizeDeviceID(raw string) (string, bool) {
	cleaned := strings.ReplaceAll(strings.ReplaceAll(strings.TrimSpace(raw), " ", ""), "-", "")
	if !deviceIDPattern.MatchString(cleaned) {
		return "", false
	}
	return cleaned, true
}

/**
 * computePasswordVerifier 计算指定设备 ID 与密码模式的 SHA-256 校验摘要
 * 参数：deviceID - 9 位设备 ID；mode - "fixed" 或 "temp"；password - 明文密码
 * 返回：64 位小写十六进制 SHA-256 字符串
 */
func computePasswordVerifier(deviceID, mode, password string) string {
	sum := sha256.Sum256([]byte("piulink-pwd-v1\n" + deviceID + "\n" + mode + "\n" + password))
	return hex.EncodeToString(sum[:])
}

/**
 * pruneLocked 清理已过期的设备记录与失败限流桶（调用前需持有锁）
 * 参数：now - 当前时间
 */
func (r *deviceRegistry) pruneLocked(now time.Time) {
	for id, item := range r.byID {
		if !now.Before(item.until) {
			delete(r.byID, id)
		}
	}
	for key, bucket := range r.failures {
		if !now.Before(bucket.until) {
			delete(r.failures, key)
		}
	}
}

/**
 * issueAccessGrant 为密码鉴权通过的会话签发短期免弹窗授权票据
 * 参数：deviceID - 9 位设备 ID；room - 房间号；authMode - 鉴权模式；now - 当前时间
 * 返回：格式为 "<unixExp>.<hmacHex>" 的授权票据字符串
 */
func (r *deviceRegistry) issueAccessGrant(deviceID, room, authMode string, now time.Time) string {
	exp := now.Add(deviceGrantValidity).Unix()
	mac := hmac.New(sha256.New, r.grantSecret)
	mac.Write([]byte(fmt.Sprintf("%s\n%s\n%s\n%d", deviceID, room, authMode, exp)))
	return fmt.Sprintf("%d.%s", exp, hex.EncodeToString(mac.Sum(nil)))
}

/**
 * recordFailureLocked 记录单次密码验证失败并返回是否已触发限流（调用前需持有锁）
 * 参数：key - 限流键（通常为设备 ID 与来源 IP 组合）；now - 当前时间
 * 返回：若超过阈值返回 true
 */
func (r *deviceRegistry) recordFailureLocked(key string, now time.Time) bool {
	bucket := r.failures[key]
	if !now.Before(bucket.until) {
		bucket = failBucket{count: 0, until: now.Add(deviceFailWindow)}
	}
	bucket.count++
	r.failures[key] = bucket
	return bucket.count > deviceFailLimit
}

/**
 * isRateLimitedLocked 检查指定限流键当前是否处于冷却状态（调用前需持有锁）
 * 参数：key - 限流键；now - 当前时间
 * 返回：若处于冷却状态返回 true
 */
func (r *deviceRegistry) isRateLimitedLocked(key string, now time.Time) bool {
	bucket, ok := r.failures[key]
	return ok && now.Before(bucket.until) && bucket.count >= deviceFailLimit
}

/**
 * handleDeviceRegister 处理 Host 的 9 位设备 ID 与双模式密码摘要注册请求
 * 参数：w - HTTP 响应写入器；req - HTTP 请求；owner - Host 持有者凭据；d - 主目录实例
 */
func (r *deviceRegistry) handleDeviceRegister(w http.ResponseWriter, req *http.Request, owner string, d *directory) {
	// 1. 解析并校验请求体
	var body deviceRegisterRequest
	decoder := json.NewDecoder(http.MaxBytesReader(w, req.Body, 4096))
	decoder.DisallowUnknownFields()
	if decoder.Decode(&body) != nil || !errors.Is(decoder.Decode(new(any)), io.EOF) {
		w.WriteHeader(http.StatusBadRequest)
		return
	}
	if !uuid.MatchString(body.HostID) || len(body.Addresses) > 12 {
		w.WriteHeader(http.StatusBadRequest)
		return
	}
	fixed := strings.ToLower(strings.TrimSpace(body.FixedVerifier))
	temp := strings.ToLower(strings.TrimSpace(body.TempVerifier))
	if fixed == "" && temp == "" {
		w.WriteHeader(http.StatusBadRequest)
		return
	}
	if (fixed != "" && !sha256HexPattern.MatchString(fixed)) ||
		(temp != "" && !sha256HexPattern.MatchString(temp)) {
		w.WriteHeader(http.StatusBadRequest)
		return
	}
	if body.HostKey != "" && !sha256HexPattern.MatchString(strings.ToLower(body.HostKey)) {
		w.WriteHeader(http.StatusBadRequest)
		return
	}

	// 2. 确定或校验 9 位设备 ID
	deviceID := ""
	if strings.TrimSpace(body.DeviceID) == "" {
		deviceID = deriveDeviceID(owner, body.HostID)
	} else {
		var ok bool
		deviceID, ok = normalizeDeviceID(body.DeviceID)
		if !ok {
			w.WriteHeader(http.StatusBadRequest)
			return
		}
	}

	// 3. 过滤并汇总候选 IP 地址
	seen := map[string]bool{}
	addresses := []string{}
	for _, rawAddr := range body.Addresses {
		ip, valid := candidate(rawAddr)
		if !valid {
			w.WriteHeader(http.StatusBadRequest)
			return
		}
		if !seen[ip] {
			seen[ip] = true
			addresses = append(addresses, ip)
		}
	}
	peer := req.Header.Get("X-PiuLink-Peer")
	if ip, valid := candidate(peer); valid && !seen[ip] {
		addresses = append(addresses, ip)
	}
	if len(addresses) == 0 {
		w.WriteHeader(http.StatusBadRequest)
		return
	}

	// 4. 同步写入底层 room 目录以兼容 v2/v3 打洞及中继信令
	now := d.now()
	room := roomKey(owner, body.HostID)
	d.Lock()
	d.rooms[room] = entry{
		presence: presence{HostID: body.HostID, Addresses: addresses},
		until:    now.Add(lease),
		peer:     peer,
	}
	d.Unlock()

	// 5. 校验设备 ID 归属权并写入注册表
	r.Lock()
	defer r.Unlock()
	r.pruneLocked(now)
	if existing, ok := r.byID[deviceID]; ok && existing.owner != owner {
		w.WriteHeader(http.StatusConflict)
		return
	}
	if len(r.byID) >= deviceMaxEntries {
		w.WriteHeader(http.StatusServiceUnavailable)
		return
	}
	r.byID[deviceID] = deviceEntry{
		deviceID:      deviceID,
		owner:         owner,
		room:          room,
		hostID:        body.HostID,
		addresses:     addresses,
		hostKey:       strings.ToUpper(body.HostKey),
		fixedVerifier: fixed,
		tempVerifier:  temp,
		until:         now.Add(lease),
		peer:          peer,
	}

	// 6. 返回已绑定的 9 位设备 ID、房间号与中继地址
	relayAddr := relayPublicAddr()
	sendJSON(w, map[string]any{
		"deviceId":     deviceID,
		"room":         room,
		"relayAddr":    relayAddr,
		"relayEnabled": relayAddr != "",
	})
}

/**
 * handleDeviceResolve 处理客户端使用 9 位设备 ID 与密码摘要发起的连接解析请求
 * 参数：w - HTTP 响应写入器；req - HTTP 请求；d - 主目录实例
 */
func (r *deviceRegistry) handleDeviceResolve(w http.ResponseWriter, req *http.Request, d *directory) {
	// 1. 解析并校验请求参数
	var body deviceResolveRequest
	decoder := json.NewDecoder(http.MaxBytesReader(w, req.Body, 2048))
	decoder.DisallowUnknownFields()
	if decoder.Decode(&body) != nil || !errors.Is(decoder.Decode(new(any)), io.EOF) {
		w.WriteHeader(http.StatusBadRequest)
		return
	}
	deviceID, ok := normalizeDeviceID(body.DeviceID)
	if !ok {
		w.WriteHeader(http.StatusBadRequest)
		return
	}
	fixed := strings.ToLower(strings.TrimSpace(body.FixedVerifier))
	temp := strings.ToLower(strings.TrimSpace(body.TempVerifier))
	if (fixed == "" && temp == "") ||
		(fixed != "" && !sha256HexPattern.MatchString(fixed)) ||
		(temp != "" && !sha256HexPattern.MatchString(temp)) {
		w.WriteHeader(http.StatusBadRequest)
		return
	}

	// 2. 检查防爆破限流并查找设备记录
	now := d.now()
	peer := req.Header.Get("X-PiuLink-Peer")
	if peer == "" {
		peer = req.RemoteAddr
	}
	limitKey := deviceID + "|" + peer

	r.Lock()
	defer r.Unlock()
	r.pruneLocked(now)
	if r.isRateLimitedLocked(limitKey, now) {
		w.WriteHeader(http.StatusTooManyRequests)
		return
	}
	item, exists := r.byID[deviceID]
	if !exists || !now.Before(item.until) {
		w.WriteHeader(http.StatusNotFound)
		return
	}

	// 3. 常量时间比对固定密码或临时密码摘要
	authMode := ""
	if item.fixedVerifier != "" && fixed != "" &&
		subtle.ConstantTimeCompare([]byte(item.fixedVerifier), []byte(fixed)) == 1 {
		authMode = "fixed"
	} else if item.tempVerifier != "" && temp != "" &&
		subtle.ConstantTimeCompare([]byte(item.tempVerifier), []byte(temp)) == 1 {
		authMode = "temp"
	}
	if authMode == "" {
		if r.recordFailureLocked(limitKey, now) {
			w.WriteHeader(http.StatusTooManyRequests)
			return
		}
		w.WriteHeader(http.StatusUnauthorized)
		return
	}

	// 4. 鉴权通过，清除失败记录并返回连接元数据与免弹窗票据
	delete(r.failures, limitKey)
	relayAddr := relayPublicAddr()
	sendJSON(w, deviceResolveResponse{
		DeviceID:     item.deviceID,
		Room:         item.room,
		HostID:       item.hostID,
		Addresses:    item.addresses,
		HostKey:      item.hostKey,
		AuthMode:     authMode,
		AccessGrant:  r.issueAccessGrant(item.deviceID, item.room, authMode, now),
		RelayAddr:    relayAddr,
		RelayEnabled: relayAddr != "",
	})
}
