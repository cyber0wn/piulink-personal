package main

import (
	"bytes"
	"crypto/rand"
	"crypto/x509"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"io"
	"net/http"
	"regexp"
	"strings"
	"sync"
	"time"
)

type offer struct {
	ID        string `json:"id"`
	Time      int64  `json:"time"`
	Cert      string `json:"cert"`
	Wrapped   string `json:"wrapped"`
	Signature string `json:"signature"`
}
type iceInfo struct {
	User        string   `json:"user"`
	Password    string   `json:"password"`
	Candidates  []string `json:"candidates"`
	Fingerprint string   `json:"fingerprint"`
	Proof       string   `json:"proof"`
}
type signalEvent struct {
	Seq        uint32          `json:"seq"`
	ServerTime int64           `json:"serverTimeMs"`
	Payload    json.RawMessage `json:"payload"`
}

const maxV3Events = 32
const maxV3PayloadBytes = 4096

type call struct {
	room        string
	offer       offer
	expires     time.Time
	tickets     [2]string
	ice         [2]*iceInfo
	lastOffered time.Time
	v3Seen      [2]bool
	v3Events    [2][]signalEvent
	v3Wake      [2]chan struct{}
	relayTokens [2]string
	relayHostFP string
	relayWake   chan struct{}
}
type punchState struct {
	sync.Mutex
	calls map[string]*call
	hosts map[string]hostPoll
}
type hostPoll struct {
	cert         string
	until        time.Time
	publicDirect string
	busy         bool
}

var punches = punchState{calls: map[string]*call{}, hosts: map[string]hostPoll{}}
var sidPattern = regexp.MustCompile("^[a-f0-9]{32}$")
var candidatePattern = regexp.MustCompile(`^[[:alnum:]+/]{1,32} 1 (?i:udp) [0-9]+ [0-9a-fA-F:.]+ [0-9]+ typ (host|srflx)( raddr [0-9a-fA-F:.]+ rport [0-9]+)?( ufrag [[:alnum:]+/_-]{1,128})?( generation [0-9]+)?( network-id [0-9]+)?( network-cost [0-9]+)?$`)

func newTicket() string { var b [32]byte; rand.Read(b[:]); return hex.EncodeToString(b[:]) }
func decodeSmall(w http.ResponseWriter, r *http.Request, v any) bool {
	d := json.NewDecoder(http.MaxBytesReader(w, r.Body, 8192))
	d.DisallowUnknownFields()
	if d.Decode(v) != nil || d.Decode(new(any)) != io.EOF {
		w.WriteHeader(400)
		return false
	}
	return true
}
func validCert(s string) bool {
	b, err := base64.StdEncoding.DecodeString(s)
	if err != nil || len(b) > 3072 {
		return false
	}
	_, err = x509.ParseCertificate(b)
	return err == nil
}
func sendJSON(w http.ResponseWriter, v any) {
	w.Header().Set("Content-Type", "application/json")
	json.NewEncoder(w).Encode(v)
}
func (d *directory) online(room string) bool {
	d.Lock()
	defer d.Unlock()
	e, ok := d.rooms[room]
	return ok && d.now().Before(e.until)
}
func (s *punchState) prune(now time.Time) {
	for id, c := range s.calls {
		if !now.Before(c.expires) {
			delete(s.calls, id)
		}
	}
	for id, h := range s.hosts {
		if !now.Before(h.until) {
			delete(s.hosts, id)
		}
	}
}
func (s *punchState) serve(w http.ResponseWriter, r *http.Request, key string, d *directory) {
	now := d.now()
	switch r.URL.Path {
	case prefix + "v2/host":
		var req struct {
			HostID string `json:"hostId"`
			Cert   string `json:"cert"`
		}
		if !decodeSmall(w, r, &req) {
			return
		}
		room := roomKey(key, req.HostID)
		if !d.online(room) {
			w.WriteHeader(404)
			return
		}
		if !validCert(req.Cert) {
			w.WriteHeader(400)
			return
		}
		s.Lock()
		defer s.Unlock()
		s.prune(now)
		status := r.Header.Get("X-PiuLink-Public-Direct")
		if status != "enabled" && status != "disabled" {
			status = ""
		}
		busy := r.Header.Get("X-PiuLink-Host-Busy") == "1"
		s.hosts[room] = hostPoll{cert: req.Cert, until: now.Add(15 * time.Second), publicDirect: status, busy: busy}
		if busy {
			w.WriteHeader(http.StatusNoContent)
			return
		}
		// Receiving the Host's authenticated ICE description or v3 signal acknowledges the offer.
		// A lost poll reply must not consume it. New offers take precedence over retries.
		var next *call
		for _, c := range s.calls {
			if c.room != room || c.ice[1] != nil || c.v3Seen[1] || now.Sub(c.lastOffered) < 4*time.Second {
				continue
			}
			if next == nil || c.lastOffered.Before(next.lastOffered) {
				next = c
			}
		}
		if next != nil {
			next.lastOffered = now
			sendJSON(w, map[string]any{"offer": next.offer, "ticket": next.tickets[1]})
			return
		}
		w.WriteHeader(204)
	case prefix + "v2/identity":
		s.Lock()
		h := s.hosts[key]
		s.Unlock()
		if !now.Before(h.until) || !d.online(key) {
			w.WriteHeader(404)
			return
		}
		reply := map[string]string{"cert": h.cert}
		if h.publicDirect != "" {
			reply["publicDirect"] = h.publicDirect
		}
		sendJSON(w, reply)
	case prefix + "v2/open":
		if !d.online(key) {
			w.WriteHeader(404)
			return
		}
		var o offer
		if !decodeSmall(w, r, &o) {
			return
		}
		if !sidPattern.MatchString(o.ID) || o.Time < now.Unix()-45 || o.Time > now.Unix()+45 || len(o.Wrapped) > 768 || len(o.Signature) > 768 || !validCert(o.Cert) {
			w.WriteHeader(400)
			return
		}
		s.Lock()
		defer s.Unlock()
		s.prune(now)
		host, ok := s.hosts[key]
		if !ok {
			w.WriteHeader(404)
			return
		}
		if host.publicDirect == "disabled" {
			w.WriteHeader(http.StatusForbidden)
			return
		}
		if existing := s.calls[o.ID]; existing != nil {
			// The opening reply can be lost after allocation. Only an identical
			// signed request in the same room may recover its source ticket.
			if existing.room == key && existing.offer == o {
				sendJSON(w, map[string]string{"ticket": existing.tickets[0]})
				return
			}
			w.WriteHeader(409)
			return
		}
		if host.busy {
			w.Header().Set("Retry-After", "2")
			w.WriteHeader(http.StatusTooManyRequests)
			return
		}
		n := 0
		for _, c := range s.calls {
			if c.room == key {
				n++
			}
		}
		if n >= 8 || len(s.calls) >= 512 {
			w.WriteHeader(429)
			return
		}
		c := &call{room: key, offer: o, expires: now.Add(65 * time.Second), tickets: [2]string{newTicket(), newTicket()}}
		s.calls[o.ID] = c
		sendJSON(w, map[string]string{"ticket": c.tickets[0]})
	case prefix + "v2/exchange":
		var req struct {
			ID   string  `json:"id"`
			Info iceInfo `json:"info"`
		}
		if !decodeSmall(w, r, &req) {
			return
		}
		s.Lock()
		defer s.Unlock()
		c := s.calls[req.ID]
		if c == nil || !now.Before(c.expires) {
			w.WriteHeader(404)
			return
		}
		role := 0
		if key == c.tickets[1] {
			role = 1
		} else if key != c.tickets[0] {
			w.WriteHeader(403)
			return
		}
		info := req.Info
		if len(info.Candidates) < 1 || len(info.Candidates) > 24 || len(info.User) > 128 || len(info.Password) > 128 || len(info.Proof) != 43 || (role == 1 && !credential.MatchString(info.Fingerprint)) || (role == 0 && info.Fingerprint != "") {
			w.WriteHeader(400)
			return
		}
		for _, cand := range info.Candidates {
			if len(cand) > 240 || !candidatePattern.MatchString(cand) {
				w.WriteHeader(400)
				return
			}
		}
		if c.ice[role] == nil {
			c.ice[role] = &info
			s.wakeV3Locked(c, 1-role)
		}
		if peer := c.ice[1-role]; peer != nil {
			sendJSON(w, peer)
		} else {
			w.WriteHeader(204)
		}
	default:
		http.NotFound(w, r)
	}
}

func (s *punchState) wakeV3Locked(c *call, role int) {
	if ch := c.v3Wake[role]; ch != nil {
		close(ch)
		c.v3Wake[role] = nil
	}
}

func (c *call) peerMode(role int) string {
	peer := 1 - role
	if c.v3Seen[peer] {
		return "v3"
	}
	if c.ice[peer] != nil {
		return "v2"
	}
	return "unknown"
}

func (s *punchState) serveV3(w http.ResponseWriter, r *http.Request, key string, d *directory) {
	now := d.now()
	switch r.URL.Path {
	case prefix + "v3/signal":
		var req struct {
			ID      string          `json:"id"`
			Payload json.RawMessage `json:"payload"`
		}
		if !decodeSmall(w, r, &req) {
			return
		}
		trimmed := bytes.TrimSpace(req.Payload)
		if !sidPattern.MatchString(req.ID) || len(trimmed) < 2 || len(trimmed) > maxV3PayloadBytes || trimmed[0] != '{' || !json.Valid(trimmed) {
			w.WriteHeader(400)
			return
		}
		s.Lock()
		defer s.Unlock()
		c := s.calls[req.ID]
		if c == nil || !now.Before(c.expires) {
			w.WriteHeader(404)
			return
		}
		role := 0
		if key == c.tickets[1] {
			role = 1
		} else if key != c.tickets[0] {
			w.WriteHeader(403)
			return
		}
		if len(c.v3Events[role]) >= maxV3Events {
			w.WriteHeader(http.StatusTooManyRequests)
			return
		}
		seq := uint32(len(c.v3Events[role]) + 1)
		ev := signalEvent{
			Seq:        seq,
			ServerTime: now.UnixMilli(),
			Payload:    append(json.RawMessage(nil), trimmed...),
		}
		c.v3Events[role] = append(c.v3Events[role], ev)
		c.v3Seen[role] = true
		s.wakeV3Locked(c, 1-role)
		extra := extraStunServers
		if extra == nil {
			extra = []string{}
		}
		relayAddr := relayPublicAddr()
		sendJSON(w, map[string]any{
			"ackSeq":       seq,
			"serverTimeMs": now.UnixMilli(),
			"peerMode":     c.peerMode(role),
			"extraStun":    extra,
			"relayAddr":    relayAddr,
			"relayEnabled": relayAddr != "",
		})
	case prefix + "v3/poll":
		var req struct {
			ID       string `json:"id"`
			AfterSeq uint32 `json:"afterSeq"`
			WaitMs   int    `json:"waitMs"`
		}
		if !decodeSmall(w, r, &req) || !sidPattern.MatchString(req.ID) {
			w.WriteHeader(400)
			return
		}
		waitMs := req.WaitMs
		if waitMs < 0 {
			waitMs = 0
		} else if waitMs > 4000 {
			waitMs = 4000
		}
		collect := func(c *call, role int, current time.Time) map[string]any {
			peer := 1 - role
			events := []signalEvent{}
			// Leave room for the outer JSON object within the client's 32 KiB response limit.
			const eventBudget = 30 * 1024
			size := 0
			for _, ev := range c.v3Events[peer] {
				if ev.Seq <= req.AfterSeq {
					continue
				}
				encoded, err := json.Marshal(ev)
				if err != nil || size+len(encoded)+1 > eventBudget {
					break
				}
				events = append(events, ev)
				size += len(encoded) + 1
			}
			return map[string]any{
				"serverTimeMs": current.UnixMilli(),
				"peerMode":     c.peerMode(role),
				"events":       events,
			}
		}

		s.Lock()
		c := s.calls[req.ID]
		if c == nil || !now.Before(c.expires) {
			s.Unlock()
			w.WriteHeader(404)
			return
		}
		role := 0
		if key == c.tickets[1] {
			role = 1
		} else if key != c.tickets[0] {
			s.Unlock()
			w.WriteHeader(403)
			return
		}
		resp := collect(c, role, now)
		events := resp["events"].([]signalEvent)
		if len(events) > 0 || resp["peerMode"] == "v2" || waitMs == 0 {
			s.Unlock()
			sendJSON(w, resp)
			return
		}
		ch := c.v3Wake[role]
		if ch == nil {
			ch = make(chan struct{})
			c.v3Wake[role] = ch
		}
		s.Unlock()

		timer := time.NewTimer(time.Duration(waitMs) * time.Millisecond)
		select {
		case <-ch:
		case <-timer.C:
		case <-r.Context().Done():
		}
		timer.Stop()

		now = d.now()
		s.Lock()
		c = s.calls[req.ID]
		if c == nil || !now.Before(c.expires) {
			s.Unlock()
			w.WriteHeader(404)
			return
		}
		resp = collect(c, role, now)
		s.Unlock()
		sendJSON(w, resp)
	case prefix + "v3/relay":
		// 1. 解析中继降级申请请求
		var req struct {
			ID          string `json:"id"`
			Fingerprint string `json:"fingerprint"`
			WaitMs      int    `json:"waitMs"`
		}
		if !decodeSmall(w, r, &req) || !sidPattern.MatchString(req.ID) {
			w.WriteHeader(400)
			return
		}
		fp := strings.ToLower(strings.TrimSpace(req.Fingerprint))
		if fp != "" && !credential.MatchString(fp) {
			w.WriteHeader(400)
			return
		}
		waitMs := req.WaitMs
		if waitMs < 0 {
			waitMs = 0
		} else if waitMs > 4000 {
			waitMs = 4000
		}

		relayAddr := relayPublicAddr()
		if relayAddr == "" {
			w.WriteHeader(http.StatusServiceUnavailable)
			return
		}

		// 2. 校验会话与角色票据，并为双端分配一次性中继令牌
		s.Lock()
		c := s.calls[req.ID]
		if c == nil || !now.Before(c.expires) {
			s.Unlock()
			w.WriteHeader(404)
			return
		}
		role := 0
		if key == c.tickets[1] {
			role = 1
		} else if key != c.tickets[0] {
			s.Unlock()
			w.WriteHeader(403)
			return
		}
		if c.relayTokens[0] == "" || c.relayTokens[1] == "" {
			c.relayTokens = [2]string{newTicket(), newTicket()}
		}
		// 延长会话有效期并同步注册到令牌中继器
		relayExp := now.Add(90 * time.Second)
		if relayExp.After(c.expires) {
			c.expires = relayExp
		}
		defaultRelay.registerPermit(req.ID, c.relayTokens[0], c.relayTokens[1], c.expires)

		// 3. Host 侧提交临时证书指纹并唤醒等待中的 Source
		if role == 1 && fp != "" && c.relayHostFP == "" {
			c.relayHostFP = fp
			if c.relayWake != nil {
				close(c.relayWake)
				c.relayWake = nil
			}
		}
		token := c.relayTokens[role]
		hostFP := c.relayHostFP
		if role == 0 && hostFP == "" && waitMs > 0 {
			ch := c.relayWake
			if ch == nil {
				ch = make(chan struct{})
				c.relayWake = ch
			}
			s.Unlock()

			timer := time.NewTimer(time.Duration(waitMs) * time.Millisecond)
			select {
			case <-ch:
			case <-timer.C:
			case <-r.Context().Done():
			}
			timer.Stop()

			s.Lock()
			c = s.calls[req.ID]
			if c == nil || !d.now().Before(c.expires) {
				s.Unlock()
				w.WriteHeader(404)
				return
			}
			hostFP = c.relayHostFP
		}
		s.Unlock()

		// 4. 返回中继节点地址、专属一次性令牌以及 Host 证书指纹
		sendJSON(w, map[string]any{
			"relayAddr":       relayAddr,
			"relayToken":      token,
			"hostFingerprint": hostFP,
			"relayEnabled":    true,
		})
	default:
		http.NotFound(w, r)
	}
}
