package main

import (
	"bytes"
	"encoding/binary"
	"net"
	"time"
)

// A Binding-only dual-stack STUN responder. No allocations, permissions or TURN channels.
func serveSTUN(conn *net.UDPConn) {
	var buf [1024]byte
	cookie := []byte{0x21, 0x12, 0xa4, 0x42}
	counts := map[string]int{}
	next := time.Now().Add(time.Second)
	for {
		n, peer, err := conn.ReadFromUDP(buf[:])
		if err != nil {
			return
		}
		if n < 20 || n >= len(buf) || n%4 != 0 || binary.BigEndian.Uint16(buf[:2]) != 1 || int(binary.BigEndian.Uint16(buf[2:4])) != n-20 || !bytes.Equal(buf[4:8], cookie) {
			continue
		}
		now := time.Now()
		if now.After(next) {
			clear(counts)
			next = now.Add(time.Second)
		}
		ipKey := peer.IP.String()
		if len(counts) >= 2048 || counts[ipKey] >= 60 {
			continue
		}
		var out [44]byte
		copy(out[:20], buf[:20])
		binary.BigEndian.PutUint16(out[:2], 0x0101)
		binary.BigEndian.PutUint16(out[20:22], 0x0020)
		binary.BigEndian.PutUint16(out[26:28], uint16(peer.Port)^0x2112)
		if v4 := peer.IP.To4(); v4 != nil {
			counts[ipKey]++
			binary.BigEndian.PutUint16(out[2:4], 12)
			binary.BigEndian.PutUint16(out[22:24], 8)
			out[25] = 0x01
			for i := 0; i < 4; i++ {
				out[28+i] = v4[i] ^ cookie[i]
			}
			conn.WriteToUDP(out[:32], peer)
		} else if v6 := peer.IP.To16(); v6 != nil {
			counts[ipKey]++
			binary.BigEndian.PutUint16(out[2:4], 24)
			binary.BigEndian.PutUint16(out[22:24], 20)
			out[25] = 0x02
			for i := 0; i < 4; i++ {
				out[28+i] = v6[i] ^ cookie[i]
			}
			for i := 0; i < 12; i++ {
				out[32+i] = v6[4+i] ^ buf[8+i]
			}
			conn.WriteToUDP(out[:44], peer)
		}
	}
}
