package main

import (
	"encoding/json"
	"maps"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"strings"
	"testing"
	"time"
)

func TestPublicStatusRoutesExposeTheSameEndpointsAsStandalone(t *testing.T) {
	paths := func(filename string) map[string]bool {
		t.Helper()
		source, err := os.ReadFile(filename)
		if err != nil {
			t.Fatal(err)
		}
		result := make(map[string]bool)
		for _, line := range strings.Split(string(source), "\n") {
			fields := strings.Fields(line)
			if len(fields) < 3 || !strings.HasPrefix(fields[0], "@piulink_") || fields[1] != "path" {
				continue
			}
			for _, path := range fields[2:] {
				result[path] = true
			}
		}
		return result
	}
	standalone, proxy := paths("routes.caddy"), paths("routes-with-public-status.caddy")
	if !standalone[prefix+"v3/signal"] || !standalone[prefix+"v3/poll"] || !maps.Equal(standalone, proxy) {
		t.Fatalf("standalone and public-status templates must expose all signaling routes")
	}
}

func TestPublicStatusProxyPreservesLegacyRegistration(t *testing.T) {
	owner := strings.Repeat("a", 64)
	hostID := "00000000-0000-4000-8000-000000000001"
	room := roomKey(owner, hostID)
	now := time.Now()
	accept, cert := true, "the legacy service's certificate"
	upstream := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == prefix+"v2/host" {
			if !accept {
				w.WriteHeader(http.StatusNotFound)
				return
			}
			w.WriteHeader(http.StatusNoContent)
			return
		}
		sendJSON(w, map[string]string{"cert": cert})
	}))
	defer upstream.Close()
	address, _ := url.Parse(upstream.URL)
	proxy := publicStatusProxy(address, func() time.Time { return now })
	poll := func(status string, expected int) {
		t.Helper()
		body, _ := json.Marshal(map[string]string{"hostId": hostID, "cert": cert})
		r := httptest.NewRequest("POST", prefix+"v2/host", strings.NewReader(string(body)))
		r.Header.Set("Authorization", "Bearer "+owner)
		r.Header.Set("X-PiuLink-Public-Direct", status)
		w := httptest.NewRecorder()
		proxy.ServeHTTP(w, r)
		if w.Code != expected {
			t.Fatalf("heartbeat returned %d, want %d", w.Code, expected)
		}
	}
	check := func(expected string) {
		t.Helper()
		r := httptest.NewRequest("POST", prefix+"v2/identity", nil)
		r.Header.Set("Authorization", "Bearer "+room)
		w := httptest.NewRecorder()
		proxy.ServeHTTP(w, r)
		var result map[string]string
		if w.Code != 200 || json.Unmarshal(w.Body.Bytes(), &result) != nil ||
			result["cert"] != cert || result["publicDirect"] != expected {
			t.Fatalf("unexpected identity status: %q", w.Body.String())
		}
	}
	poll("enabled", 204)
	check("enabled")
	accept = false
	poll("disabled", 404)
	check("enabled")
	accept = true
	poll("disabled", 204)
	check("disabled")
	poll("", 204)
	check("")
	poll("enabled", 204)
	now = now.Add(16 * time.Second)
	check("")
}
