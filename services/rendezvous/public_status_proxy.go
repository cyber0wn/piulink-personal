package main

import (
	"bytes"
	"context"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httputil"
	"net/url"
	"strings"
	"sync"
	"time"
)

type statusRequestKey struct{}

type statusRequest struct {
	room string
	host *hostPoll
}

// The legacy rendezvous still authenticates registrations and owns all rooms,
// invitations and ICE exchanges. This proxy adds only short-lived Host status.
func publicStatusProxy(upstream *url.URL, now func() time.Time) http.Handler {
	var mu sync.Mutex
	hosts := make(map[string]hostPoll)
	proxy := &httputil.ReverseProxy{
		Rewrite: func(request *httputil.ProxyRequest) { request.SetURL(upstream) },
		ModifyResponse: func(response *http.Response) error {
			request, _ := response.Request.Context().Value(statusRequestKey{}).(statusRequest)
			if request.room == "" {
				return nil
			}
			if request.host != nil {
				if response.StatusCode != http.StatusOK && response.StatusCode != http.StatusNoContent {
					return nil
				}
				mu.Lock()
				defer mu.Unlock()
				current := now()
				for room, entry := range hosts {
					if !current.Before(entry.until) {
						delete(hosts, room)
					}
				}
				if existing, ok := hosts[request.room]; ok && existing.until.After(request.host.until) {
					return nil
				}
				if current.Before(request.host.until) && (len(hosts) < maxRooms || hosts[request.room].cert != "") {
					hosts[request.room] = *request.host
				}
				return nil
			}
			if response.StatusCode != http.StatusOK {
				return nil
			}
			mu.Lock()
			host := hosts[request.room]
			mu.Unlock()
			if host.publicDirect == "" || !now().Before(host.until) {
				return nil
			}
			body, err := io.ReadAll(response.Body)
			response.Body.Close()
			if err != nil {
				return err
			}
			var identity map[string]json.RawMessage
			var cert string
			if json.Unmarshal(body, &identity) == nil &&
				json.Unmarshal(identity["cert"], &cert) == nil && cert == host.cert {
				identity["publicDirect"] = json.RawMessage(`"` + host.publicDirect + `"`)
				body, _ = json.Marshal(identity)
				response.Header.Del("Content-Length")
				response.ContentLength = int64(len(body))
			}
			response.Body = io.NopCloser(bytes.NewReader(body))
			return nil
		},
	}
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodPost || (r.URL.Path != prefix+"v2/host" && r.URL.Path != prefix+"v2/identity") {
			http.NotFound(w, r)
			return
		}
		key, ok := strings.CutPrefix(r.Header.Get("Authorization"), "Bearer ")
		if !ok || !credential.MatchString(key) {
			proxy.ServeHTTP(w, r)
			return
		}
		request := statusRequest{room: key}
		if r.URL.Path == prefix+"v2/host" {
			body, err := io.ReadAll(http.MaxBytesReader(w, r.Body, 8192))
			r.Body.Close()
			if err != nil {
				w.WriteHeader(http.StatusBadRequest)
				return
			}
			r.Body = io.NopCloser(bytes.NewReader(body))
			var host struct{ HostID, Cert string }
			if json.Unmarshal(body, &host) != nil || !uuid.MatchString(host.HostID) {
				proxy.ServeHTTP(w, r)
				return
			}
			status := r.Header.Get("X-PiuLink-Public-Direct")
			if status != "enabled" && status != "disabled" {
				status = ""
			}
			request.room = roomKey(key, host.HostID)
			request.host = &hostPoll{cert: host.Cert, until: now().Add(15 * time.Second), publicDirect: status}
		}
		proxy.ServeHTTP(w, r.WithContext(context.WithValue(r.Context(), statusRequestKey{}, request)))
	})
}

func servePublicStatusProxy() error {
	upstream := &url.URL{Scheme: "http", Host: "127.0.0.1:5086"}
	server := &http.Server{
		Addr: "127.0.0.1:5087", Handler: publicStatusProxy(upstream, time.Now),
		ReadTimeout: 4 * time.Second, ReadHeaderTimeout: 3 * time.Second,
		WriteTimeout: 8 * time.Second, IdleTimeout: 10 * time.Second, MaxHeaderBytes: 4096,
	}
	return server.ListenAndServe()
}
