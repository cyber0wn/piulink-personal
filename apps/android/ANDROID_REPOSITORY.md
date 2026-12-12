# Android 源码位置

公开版直接包含 [Android 工程](../../piulink-android/README.md) 以及纯 Rust 跨平台串流与直连内核 [android-core](../../engines/rust/integration/android-core/Cargo.toml)、[wire](../../engines/rust/integration/wire/Cargo.toml)、[client-core](../../engines/rust/client-core/Cargo.toml) 和 [tunnel](../../engines/rust/tunnel/Cargo.toml)。它们在同一版本树中，可以从一次普通 Git 克隆或完整源码 ZIP 直接构建，不再依赖 `moonlight-common-c`、C `enet`、预编译 `openssl` 或 Go 工具链。

Android 工程界面层源自 Moonlight Android 与 Moonlight Skylark。`nonRoot` 与 `root` 构建均通过 Cargo 与 Android NDK LLVM 编译纯 Rust `libmoonlight-core.so`，完整承载 RTSP 协商、ENet 控制流、RTP/FEC 视频组包、Opus 多声道音频解码、P2P ICE/QUIC/RawUDP 直连打洞、Gear 分块增量更新及无 OpenSSL 客户端证书签发。[构建步骤](../../docs/DEVELOPMENT.md) · [上游信息](UPSTREAM.md)
