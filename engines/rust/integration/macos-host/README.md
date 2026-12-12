# macOS Rust Host

这个后端在 macOS 13 或更新版本上通过 ScreenCaptureKit 获取屏幕画面，用 VideoToolbox 编码 H.264 或 HEVC，并用随整合包提供的 SVT-AV1 编码 AV1 Main8。Rust 的 `Capture` 读取完整的 Annex-B 访问单元或 AV1 低开销 OBU 时间单元，经 Rust 会话发送。以下独立构建命令可在本机验证 H.264 采集和编码。

`video::Packetizer` 复用 Windows Rust Host 的 GameStream 视频分片、FEC 和 AES-GCM 加密。会话层传入协商参数和 RTP 时间戳，再从对应的 UDP 端点发送。

在已安装 Swift 和 Rust 的 Mac 上，在图形桌面会话中运行：

```sh
cd engines/rust/integration/macos-host
scratch=$(mktemp -d)
xcrun swiftc -swift-version 6 -target "$(uname -m)-apple-macosx13.0" \
  -parse-as-library -O Capture.swift -o "$scratch/piulink-mac-capture"
cargo test --locked
cargo run --locked --example capture -- "$scratch/piulink-mac-capture" \
  --width 1280 --height 720 --fps 30 --frames 30 --request-access > "$scratch/desktop.h264"
```

首次采集时，在 macOS「隐私与安全性 → 屏幕与系统录音」中允许发起采集的应用，并重新运行命令。采集期间可移动窗口或鼠标来触发画面更新。

`input::Input` 在获得 macOS 辅助功能权限后，可对已通过会话认证的键盘、绝对及相对坐标、鼠标按钮和滚轮报告调用 CoreGraphics。在退出时释放会话按住的键和按钮。

整合包将 `PiuLinkHost`、画面采集和系统音频辅助程序放入 `PiuLinkHost.app`，由「本机被控」页启动。Host 提供 Bonjour 发现、设备授权、双向 TLS、加密 RTSP、H.264、HEVC 或 AV1 视频和 Opus 音频。由整合版启动 Host 时，「串流会话」会显示客户端地址、分辨率、帧率和当前状态。断开操作使用会话 ID，设备信任会保留。

同机回环使用随包的 Client 连接 `127.0.0.1`，验证配对和音视频收包。Rust 测试还用加密 ENet 通道将键鼠报告传到虚拟接收器。真实桌面控制需要 macOS 辅助功能授权。
