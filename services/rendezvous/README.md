# 自建 PiuLink 信令与令牌中继服务（Docker 版）

本服务面向个人自用场景，已移除网页远控入口，整合了以下三大能力：
1. **RustDesk 风格 9 位设备 ID + 双模式密码鉴权**：支持固定密码（无人值守）与临时密码（随时刷新），服务端仅校验 SHA-256 摘要，不存明文密码，并内置防爆破限流。
2. **P2P 打洞与 STUN Binding**：提供 UDP 3478/3479 双端口 STUN 及 v3 加密打洞信令，网络可达时优先纯 P2P 直连。
3. **方案三云端令牌中继（自动降级）**：当双方处于对称型 NAT 或严格防火墙导致打洞失败时，自动降级到 TCP 长度前缀密文帧中继（默认端口 `5087`，可映射为 `443` 穿透企业网），中继只透传端到端 QUIC 密文，不解密画面与输入，并支持配置单向限速。

---

## Docker 一键部署

在 Linux 服务器上进入本目录，准备环境变量并启动：

```sh
cd services/rendezvous
cp .env.example .env
# 编辑 .env，务必将 PIULINK_RELAY_PUBLIC 改为你的公网域名或 IP:端口（如 connect.example.org:5087）
nano .env

docker compose up -d --build
```

验证服务健康状态：

```sh
curl -fsS http://127.0.0.1:5086/piulink/health
```

预期返回示例：

```json
{"relayAddr":"connect.example.org:5087","relayEnabled":true,"status":"ok"}
```

---

## 端口与 HTTPS 反代说明

| 端口 | 协议 | 用途 |
| :--- | :--- | :--- |
| `5086` | TCP | HTTP 信令、9 位设备 ID 注册/解析、健康检查（建议前方用 Caddy / Nginx 反代为 HTTPS） |
| `5087` | TCP | 方案三云端令牌中继数据面（对外可按需映射到 `443` 或 `8443`） |
| `3478` / `3479` | UDP | 双端口 STUN Binding（用于公网地址探测与对称型 NAT 检测） |

使用 Caddy 反代信令接口示例（与现有 `routes.caddy` 兼容）：

```caddyfile
connect.example.org {
    handle /piulink/* {
        reverse_proxy 127.0.0.1:5086 {
            header_up X-PiuLink-Peer {remote_host}
        }
    }
}
```

---

## 核心接口一览

| 接口 | 说明 |
| :--- | :--- |
| `GET /piulink/health` | Docker 健康检查，返回服务状态与中继开关 |
| `POST /piulink/v1/device/register` | Host 携带 `Authorization: Bearer <owner>` 注册/续期 9 位设备 ID 与固定/临时密码摘要 |
| `POST /piulink/v1/device/resolve` | 客户端提交 9 位设备 ID 与密码摘要，鉴权通过后返回 `room`、`hostId`、`addresses`、`accessGrant` 与中继状态 |
| `POST /piulink/v3/signal` / `v3/poll` | P2P 打洞信令交换 |
| `POST /piulink/v3/relay` | 打洞失败时申请一次性 64-hex 中继令牌与 Host 临时证书指纹 |

---

## 本地运行单元测试

```sh
go test -v ./...
```
