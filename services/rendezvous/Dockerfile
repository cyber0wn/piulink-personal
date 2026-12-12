# syntax=docker/dockerfile:1

FROM golang:1.25-alpine AS builder
WORKDIR /src

COPY go.mod ./
COPY main.go stun.go punch.go device_id.go relay.go public_status_proxy.go ./

RUN CGO_ENABLED=0 GOOS=linux go build -trimpath -ldflags="-s -w" -o /out/piulink-rendezvous .

FROM alpine:3.21
RUN apk add --no-cache ca-certificates wget tzdata \
    && adduser -D -H -u 10001 piulink

WORKDIR /app
COPY --from=builder /out/piulink-rendezvous /usr/local/bin/piulink-rendezvous

ENV PIULINK_HTTP_LISTEN=:5086 \
    PIULINK_RELAY_LISTEN=:5087 \
    PIULINK_RELAY_PUBLIC= \
    PIULINK_RELAY_MAX_MBPS=20 \
    PIULINK_STUN_ALT_PORT=3479

EXPOSE 5086/tcp 5087/tcp 3478/udp 3479/udp

USER piulink

HEALTHCHECK --interval=30s --timeout=3s --start-period=5s --retries=3 \
    CMD wget -qO- http://127.0.0.1:5086/piulink/health >/dev/null 2>&1 || exit 1

ENTRYPOINT ["/usr/local/bin/piulink-rendezvous"]
