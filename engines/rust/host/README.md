# PiuLink Windows Rust Host 开发入口

`piulink-stream-host.exe` 是一个独立的 Windows 串流 Host 开发程序。它接受原生客户端的主机信息查询和 PIN 配对，保存配对证书，并通过双向 TLS 提供已配置的应用列表。已配对客户端可启动桌面或配置的外部应用，由同一进程协商加密 RTSP、接受控制连接并发送视频。Windows 客户端已实播 AVC、HEVC 和 AV1 SDR。默认监听 Windows 回环地址。设置 PIULINK_BIND_ADDRESS 可选择本机的单个网卡地址，非回环监听强制启用设备授权和独占显示准备。独立回环 Host 的已配对客户端可通过 `/resume` 加入同一个桌面，沿用已经建立的显示和音频路由。外部应用支持启动它的配对身份在回环模式下并发续连。进程退出时停止全部附属串流。

安装模式从 `sunshine.conf` 读取 `address_family` 和 `bind_address`，默认 IPv4，设置为 `both` 可监听 IPv4 和 IPv6。管理接口仅监听本机回环。验证范围见 [Windows 双栈](audit/dual-stack/README.md)。

非回环 HTTP 监听使用 Windows DNS-SD 发布局域网发现记录。记录使用 Host 的服务名和实际 HTTP 端口，退出时注销。验证范围见 [Windows mDNS](audit/mdns/README.md)。

## 编译与启动

在仓库根目录打开 PowerShell。视频测试需要支持 ddagrab 与 libx264 的 Windows FFmpeg 程序，同一目录还需要发行包内的 opus.dll。构建需要 Rust stable 和 Visual Studio C++ x64 构建工具。

```powershell
cargo test --locked --manifest-path engines/rust/host/Cargo.toml
cargo build --release --locked --manifest-path engines/rust/host/Cargo.toml
```

首次开发用一个新建的、只供当前 Windows 用户使用的测试目录。目录内需要 PEM 格式的 RSA 主机私钥 `host-key.pem` 和对应证书 `host.pem`。例如，在已配置 OpenSSL 的开发终端中运行以下命令。保留这个目录即可在重启后沿用同一个身份。

```powershell
$profileDir = Join-Path $env:LOCALAPPDATA ("PiuLink-Rust-Dev-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path $profileDir | Out-Null
openssl req -x509 -newkey rsa:2048 -nodes -sha256 -days 30 -subj "/CN=PiuLink-Dev" -keyout "$profileDir/host-key.pem" -out "$profileDir/host.pem"
$env:PIULINK_FFMPEG = (Get-Command ffmpeg.exe -ErrorAction Stop).Source
.\engines\rust\host\target\release\piulink-stream-host.exe $profileDir 49889 PiuLink-Dev
```

在本机原生客户端连接 `127.0.0.1:49889`。Host 控制台出现配对请求后，在同一控制台输入请求 UUID、一个空格和客户端显示的四位 PIN。程序把受信任的客户端记录在 `state.json` 中，并在 HTTPS 端口 49884 校验客户端证书。每个开发进程独占其配置目录。

## 已验证的边界

2026-12-01，两个独立配置的 Windows 接收端使用原配对同时连接回环 Host，以 DXGI/NVENC 串流 720p60 的 HEVC 和 AVC。两路接收端报告的渲染帧率分别为 60.1 和 60.0 fps。运行中仅第一路编码器确认了 4600 kbps 的调整。断开第一路后，第二路继续解码并写出 PCM，音频路由和进程优先级保持到最后一路退出，此后恢复到初始值。实播覆盖两路编码器和独立音视频传输，画面内容未做像素验收。受显示准备保护的回环包另实播两次原配对串流，拒绝了未准备显示的请求。

Rust 采集进程在 GPU 上发布同一桌面的最新画面。独立回环 Host 下两个 NVENC 进程各自读取共享纹理并保留各自的色彩转换、编码和码率控制。DXGI 和 WGC 实播分别结束了共享采集进程，两路接收端均切换到同一个新进程，在原来的加密会话内恢复。只剩一路观看时保留采集，最后一路断开后收回采集和编码进程。

WGC 和 DXGI scRGB 的八档灰阶在正序和逆序测试中均可区分。共享 HEVC、共享 AVC 与独立 HEVC 的解码样本一致。手动指定 HDR 屏幕按 BGRA 采样时，独立和共享路径都出现亮部截断。RustAnything 用原版 Sunshine 的互斥锁代码对照六种返回值，并检查了 Rust 在纹理操作失败时释放锁。

共享采集使用三个轮转 GPU 纹理槽。原版会在最多十二个槽中优先复用最近使用的空闲纹理，池满时等待。Rust 跳过被占用的槽，三个都被占用时丢弃本次更新。RustAnything 对照了原版的空闲槽选择与释放后恢复，24 种预分配槽占用场景均通过。D3D11 实测中，一路持续锁住旧帧时另一路读到了 32 张新帧，每张都读回了预期像素。三槽全部锁住时跳过更新，释放后恢复。两组原配对 Windows 720p60 实播覆盖 DXGI 和 WGC，四路画面采样通过，接收端渲染约 57 fps。结束采集进程后，两路在原会话内恢复。

把 16:9 桌面编码到 4:3 时，DXGI scRGB 和 WGC 的共享 HEVC、共享 AVC 与独立 HEVC 都清除了上下黑边，黑边像素亮度不超过 3/255。受授权保护的回环包两次通过 Windows 原配对实播和左右声道检查，接收端均报告 60.1 fps，并拒绝了未准备显示的启动请求。

受显示准备保护的 Desktop 会话也使用这套纹理池，仍需匹配配对证书和已准备的显示请求。同一输出上的分辨率替换沿用原采集进程，新输出的采集启动受原操作期限约束。DXGI 和 WGC 各做两轮独立保护态实播，从 720p 切到 540p 再回 720p，解码画面与左右声道标记均通过，渲染约 60 fps。未准备的启动返回 403，不存在的显示输出未中断原画面。采集进程被终止后，四轮均在原 RTSP 会话中恢复，断开后收回采集和编码进程。

另一次实播在发布者交出纹理句柄前终止它。Host 改用直接 Rust 采集，原配对接收端仍获得 HEVC 画面和双声道，渲染为 60.0 fps。发布者注册表被占用时，等锁计入采集更改的时限。

原版 Sunshine 的活跃会话续连接受独立编码模式，沿用已建立的 Windows 显示和主机播放位置。RustAnything 比较了原版续连的音频选择和显示配置判断，24 项均一致。以原配对在 DXGI 和 WGC 下分别实播桌面和外部应用，两路分别为 1280×720 HEVC 60 fps 和 960×540 AVC 30 fps，均显示两次源画面变化并收到双声道。后加入的客户端请求主机同时播放，原 Windows 音频路由仍持续到最后一路退出。WGC 实测中物理显示保持 3840×2160、160 Hz。外部应用实播还验证了另一个已配对身份不能续连或取消，同一应用只启动一次，并在应用退出后收回两路编码器。受显示准备保护的外部应用实播验证了 WGC 共享采集、流内改分辨率和发布者中断恢复。

普通回环会话在换屏过程中暂缓续连。新输出的第一张关键帧提交后，其显示 ID 成为后续会话的采集目标。换屏失败时，后续会话沿用原输出。DXGI 和 WGC 实播均由原配对接收端从副屏切到主屏，第二路通过 `/resume` 加入新的采集发布者，两路读回实图。另一次终止目标输出的发布者和备用编码器，第二路仍能加入原输出并显示画面。RustAnything 验证了 39 个原版快捷键索引选择与边界钳制场景。

Windows 原生客户端通过了新 PIN 配对，错误 PIN 未产生配对记录。隔离测试也验证了匿名请求无法获取应用列表。测试客户端显式固定经核对的 Host 证书后，在独立 Rust 进程重启前后均能列出 Desktop。该版本 Qt 命令行客户端在该测试环境下自动保存 Host 证书仍有问题。

用已配对的 Windows Qt 接收端启动以下命令，地址应与开发进程的端口相同。只要客户端配置目录里有对应 Host 的固定证书和原客户端私钥，重新启动进程后即可继续使用原配对。开发程序从独立目录读取现有配对时，目录内的证书、主机私钥和状态必须来自同一身份。

```powershell
& $receiver stream 127.0.0.1:49889 Desktop --720 --fps 30 --video-codec H.264 --video-decoder software --display-mode windowed --quit-after
```

2026-11-29，Windows 客户端用安装版既有证书和保存的 Host 证书完成回环实播。Rust 处理 OPTIONS、DESCRIBE、三个 SETUP、ANNOUNCE 和 PLAY，再将桌面视频发给客户端。Windows Desktop Duplication 及 libx264 由外部 FFmpeg 进程调用。测试在第二块显示器上读取客户端可见窗口像素，并与第一块显示器上交替出现的黑白色块、客户端的解码帧同时比对。安装目录内的 PiuLink-Stream.exe 也使用原配对做了独立复测。它的可见窗口在副屏呈现黑、白、黑、白，四次中心像素与主屏的源色块一致，退出后 Rust Host 回到空闲。两次预验期间原服务均在运行。

### Sunshine 停服首帧验收

2026-11-29 19:44（北京时间），安装版 Windows 接收端使用原客户端证书与先前固定的 Host 证书，通过 Windows 回环连接独立 Rust Host。启动前、首帧发送后、客户端窗口完成四次黑白变化后三次检查均显示 SunshineService 已停止，旧引擎进程数为零。发现和双向 TLS 端口均由同一个 Rust Host 进程持有。

七个加密 RTSP 请求均返回 200。Rust Host 用 48 个加密视频包发送了 1280×720 H.264 首帧。副屏上的安装版客户端窗口中心像素依次为 #000000、#FFFFFF、#000000、#FFFFFF，与主屏源画面一致。断开后 Rust Host 回到空闲，测试脚本恢复了 SunshineService。

实测 Rust Host 的 SHA-256 为 `6565ffa84906259e1dc19d0c3cd17393a10c07d1c15af52aec756e1094668592`，安装版接收端为 `aedcff9ce7ba8e15c9384b60700b79a6e7f971adbc0ce9f44db245c70902877a`。该轮覆盖视频首帧。

### 系统声音与输入

独立 Host 使用 WASAPI 采集默认播放设备的混音，编码为 48 kHz 双声道 Opus，并发送加密音频和每四个数据包对应的两个修复包。Windows 安装版接收端分别协商了 5 ms 和 10 ms 分包。源桌面先在左声道播放 719 Hz，再在右声道播放 1193 Hz，两次均在接收端解码后的 PCM 中按顺序检测出相应频率和声道。接收端使用 SDL 的文件输出，避免同机测试将接收端的播放声音再采入 Host。实际丢包、设备热切换与多声道仍待实测。

加密控制通道现在校验输入消息、过滤重复序号，并在会话结束时释放仍按住的键和鼠标按钮。对安装版接收端窗口投递 F15 按下和抬起，两次状态变化均到达 Windows。上述音频和键盘验证使用候选端口，测试期间安装版 Sunshine 服务在运行。鼠标、手柄、局域网接入和套件卸载替代仍需独立验收。

### 已配对 Windows 客户端与跨机实播

2026-11-29，在独立测试端口，安装版 Windows 接收端沿用原配对与固定的 Host 证书，以 1280×720、30 fps 连接。客户端窗口完成四次黑白变化、F15 按下与释放、左右声道测试音解码，断开后 Host 回到空闲。另一台局域网电脑使用临时授权证书和已安装的原生接收端，在独立的 X11 显示上测得 251、0、251、0 的灰度变化，接收端的鼠标侧键按下和松开传回 Windows，左右声道分别识别出 719 Hz、1193 Hz。开发测试期间原套件在其原端口运行。

### Windows 已配对客户端停服验收（2026-11-29 21:03）

独立开发目录的 Host SHA-256 为 `a2009215672c40fffc0cbaf0d03c8e4b63521bd634203274b17c1e06f8921228`。在启动、解码和画面变化后三次观测到 SunshineService 已停止，旧引擎进程数为零。Rust 进程独占发现与双向 TLS 端口。原配对的已安装 Windows 接收端窗口测得黑、白、黑、白，F15 传回 Windows。接收端先在左声道检出 719 Hz，再在右声道检出 1193 Hz，两侧各十个检测窗口。会话断开后 Host 回到空闲，测试恢复了原服务。此次验收不含系统重启与安装升级。

管理端口仅监听 IPv4 回环地址，使用 Host TLS 证书和本机管理凭据。对外监听时，同时要求设备一次性授权与已就绪的显示准备记录，并匹配客户端证书、来源地址、请求编号及指定模式。客户端通过批准后沿用加密 RTSP 和固定 UDP 端口。下一节记录了后续选屏验证。会话恢复与当前套件的服务安装流程仍待迁移。

### Windows 显示器、身份迁移与独立运行目录

`Import-WindowsHostProfile.ps1` 从套件配置读取主机证书、私钥和配对状态，在当前用户的本地应用数据下创建受保护的独立目录。它先锁定源文件、写入新目录，再一次性提交。已有配置目录会被保留。实测导入的三个文件与源文件逐字节一致。现有 Host UI 的管理客户端使用原 Windows 凭据连接 Rust 接口，读回了同样的六个配对和空闲状态。

Rust 通过 Windows 枚举已连接的活动显示器，并保留旧引擎的显示设备 UUID。实测两块物理屏的 UUID、桌面位置、主屏标志、分辨率和刷新率均匹配。使用准备阶段选定的 UUID 启动会话，Rust 在采集前重新查找 DXGI 输出。两次独立跨机开发测试分别选择副屏和主屏，确认对应的源色块在接收端完成四次黑白变化。当前支持默认采集显卡上的已连接输出，尚未验收虚拟屏上线、流内换屏和断线恢复。

`Stage-WindowsDevelopmentHost.ps1` 在新的本地目录组装 Rust Host、强制授权标记、FFmpeg、Opus 及同目录依赖。开发包默认从自身的 `codecs` 目录启动 FFmpeg。可以在仅含 System32 的 PATH 下编码。安装版 Windows 接收端与另一台局域网电脑均已对独立目录的音视频版本完成实播。最新选屏开发包的管理读回已通过。在本机针对新可执行文件出现 Windows 安全对话框后，屏幕标记被遮挡，新目录的跨机复测也未连通。该次未计作整包通过。生产套件仍需完成服务、安装升级、重启和卸载验收。
### Windows 套件构建

本目录由 Community `main` 维护。从 0.2.226 起，Windows 整合版使用独立 Rust Host。Host MSI 通过 `PiuLinkRustEngineDirectory` 选择 Rust 运行时，并沿用 Host UI 的授权、配对撤销和显示准备流程。正式套件的编码组件和组装入口见[Windows 整合版](../../../apps/windows-suite/README.md)。

管理端及 Sunshine 历史功能的逐项验证记录见[兼容性核验](audit/README.md)。

在原 Host 所属的 Windows 用户下运行 `Import-WindowsHostProfile.ps1`，把已配对身份迁入该用户的本地配置目录。脚本复制原 Host 证书、私钥和配对数据库，在写入凭据前设置私有 ACL。升级已迁移的套件时沿用该目录。

用 `cargo build --release --bins` 生成服务和串流进程。运行 `Stage-WindowsDevelopmentHost.ps1` 时，通过 `-RustHost` 和 `-RustService` 指定两个 EXE。构建 Windows Host WiX 项目时把这个目录传给 `PiuLinkRustEngineDirectory`，再用 `apps/windows-suite/Build-WindowsSuite.ps1` 与 Windows Client MSI 组装套件。升级前备份原用户状态并结束串流。

打包 ViGEmBus 驱动安装功能时，向暂存脚本传入 `-ViGEmBusInstaller`，使用 [安装验收记录](audit/vigembus-install/README.md) 指定的签名版本。

Windows x64 暂存脚本会从 `native/usb-devices` 编译 `piulink_usb_devices.dll`。已有该 DLL 及其 `licenses/piulink-usb-devices` 目录时，可用 `-UsbDevicesDirectory` 复用构建结果。USB/IP 麦克风和原生 DualSense 使用本机已启用的 usbip-win2 控制器。控制端可在串流设置选择 USB/IP 麦克风和原生 DualSense。Windows 应用从录音端点 **PiuLink USB Microphone** 收音。手柄在客户端输入到达后作为 USB HID 设备枚举。

已配对客户端通过 HTTPS `/serverinfo` 的 `PiuLinkGamepadModes` 读取当前 Host 支持的型号，选择原生 DualSense 后，在 `/launch` 或 `/resume` 传入 `gamepad=ds5`。选择 USB/IP 麦克风后，在串流中手动开启共享。活动会话使用 Companion 的 `POST /v1/displays/input-status` 查询 `virtualMicrophoneUse`，返回的 `backends` 列出可用后端，`backend` 表示当前打开的后端。仅需能力列表时可传 `capabilitiesOnly=true`。

打开麦克风时，客户端在已配对 TLS 连接上向 `GET /v1/microphone` 发送会话租约以及 `X-PiuLink-Microphone-Backend: usbip`，等待 HTTP 101 回应确认同一后端，再发送 16 kHz、16 位单声道 PCM。Host 转换为 UAC1 的 48 kHz 单声道。USB/IP 模式的 `active` 表示 Windows 应用已经打开 USB 录音接口。

Windows 服务 `PiuLinkRustStream` 自动启动。用户登录物理控制台后，服务在该用户的会话启动串流进程。首次连接仍需通过原配对证书、桌面访问授权和显示选择。当前服务版支持 IPv4、物理屏和 H.264 SDR 桌面。

### Windows 原配对客户端重启验收（2026-11-29）

本地开发套件 0.2.185（Host 0.2.179）安装后移除了旧引擎程序和 Sunshine 服务。实机于 21:43（UTC+8）重启。原用户登录后，自动服务在会话 0 运行，在物理控制台会话 1 启动 Rust Host。原先的 6 条配对和 Host 证书得到保留。双网卡的同机测试将原客户端卡片的本地地址缓存修正为用于申请授权的以太网地址。

已安装的 Windows 客户端通过原有证书和桌面授权，按 1280×720、30 fps、H.264 连接本机 Host。重启前及重启后均在客户端窗口采到黑、白、黑、白四次变化，断开后桌面恢复事务自动完成。此次覆盖本人登录后的物理桌面和本机 Windows 接收端。
