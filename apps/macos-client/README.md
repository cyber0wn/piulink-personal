# PiuLink macOS 整合版（预览）

同一个 PiuLink.app 可将这台 Mac 作为串流主机，也可连接其他设备。两个角色可独立使用。

可连接 Windows 和 Linux Host，支持邀请链接 P2P 打洞。粘贴 Host 的完整邀请会自动选择相应打洞服务；在首页「添加电脑」也可选择「用邀请链接打洞」。支持保存主机、设备授权、应用列表、窗口或全屏串流。重新打开时会选中最近连接的主机，恢复它的串流设置和上次使用的应用，可直接开始串流。点「刷新应用」可获取主机当前发布的列表。Linux 客户端与 Mac 共用这个界面。

## 将这台 Mac 作为 Host

1. 在 macOS 13 或更新版本中打开「本机被控」，选择要串流的显示器后点击「启动主机」。
2. 在客户端添加页面显示的 Mac 地址并连接，随后输入连接密码或在 Mac 的「远程连接请求」弹窗中确认授权，完成后即可在客户端选择 Desktop。
3. 首次串流时允许 macOS 屏幕录制。远程键鼠需要辅助功能权限。启动 Host 后可在「macOS 权限」查看状态并请求授权。当前串流会根据 macOS 返回的权限状态继续处理键鼠操作。
4. 在「已配对设备」中可暂停或恢复设备访问，以及撤销配对。暂停或撤销会结束该设备的活动会话。
5. 在「串流会话」可查看客户端地址、画面参数和会话状态。接有多块屏幕时，可在此处选择另一块屏幕并点击「切换串流屏幕」。切换保留当前连接、音频和编码分辨率。支持串流中选屏的客户端也可以发起切换。点击「断开串流」可结束该次连接并保留配对。
6. 在「发布应用」可选择这台 Mac 上的 `.app`。已配对的客户端可以从应用列表打开它，并串流所选显示器的完整画面。取消发布会从列表移除该应用，已打开的应用会继续运行。
7. 点击「停止主机」或退出 PiuLink 可结束主机及其会话。

Host 使用 Rust 处理配对、串流会话和封包，使用 ScreenCaptureKit 采集屏幕，用 VideoToolbox 编码 H.264 和 HEVC，用 SVT-AV1 编码 AV1。Host 会在探测相应编码能力后向客户端公布 HEVC 和 AV1。当前主要支持局域网桌面串流。

「本机被控 → 快捷控制中心 → 会话守护」默认开启。客户端断开后，Host 保留约 12 秒供重连，随后清除该会话的恢复记录。Mac 上已打开的应用继续运行。可在 Host 运行时关闭此选项，设置会在主机重启后保留。

「本机被控 → 本机连接诊断」可检查当前 Rust 主机的串流入口、活动屏幕和已监听的服务。导出的文本报告也包含系统版本、架构及 CPU 核心数。

「本机被控 → 网络 → 串流端口」可在停止主机后修改基准端口。默认 HTTP 端口为 TCP 48989，配对 HTTPS 使用基准端口减 5，RTSP 使用基准端口加 21。设备授权和文件接收仍使用 TCP 48011 和 48012。填入自定义端口后，接收方可使用页面显示的地址和端口，或通过局域网发现连接。直连邀请支持自定义端口。外部 P2P 邀请使用默认端口。

同一个应用内的命令行入口可在桌面锁屏时运行。自检和探测读取状态，无需启动主机或修改配对。

```sh
/Applications/PiuLink.app/Contents/MacOS/PiuLink.Mac --check --json
/Applications/PiuLink.app/Contents/MacOS/PiuLink.Mac --probe 192.168.1.8
/Applications/PiuLink.app/Contents/MacOS/PiuLink.Mac --ports
/Applications/PiuLink.app/Contents/MacOS/PiuLink.Mac --set-port 45691
```

`--probe` 对未指定端口的地址依次检查 48989 和 47989，并列出 HTTP、HTTPS、RTSP 和伴随服务的探测结果。`--set-port default` 恢复默认端口，保存后在下次启动主机时应用。

支持串流中修改画面模式的客户端可在连接期间调整编码分辨率和帧率。调整保留当前的音频和控制连接，以及 Mac 的系统显示设置。

已发布应用的封面使用应用图标生成。在支持输入状态的客户端里，活跃会话可查询当前采集屏幕的指针位置。授予 Mac Host 辅助功能权限后，也可查询文字输入焦点和可用的插入光标位置。

Mac Host 可将当前串流的手柄按键、方向键、摇杆和扳机映射为系统虚拟 HID 手柄。需为 Host 的签名申请 Apple 的虚拟 HID 授权。可在「本机被控 → macOS 权限」查看签名状态。游戏对通用 HID 手柄的兼容性因应用而异。

macOS 14.2 或更新版本可使用 Core Audio 采集 5.1 或 7.1 环绕声。将支持 48 kHz 多声道且提供扬声器布局的设备设为系统默认输出，在客户端选择对应的声道设置，并在 macOS 提示时允许系统音频录制。主机在双声道路由上提供立体声。

麦克风回传默认关闭。已安装 BlackHole 2ch 时，可在「本机被控 → 麦克风回传」开启并选择它，然后启动 Host。在需要录音的 Mac 应用里把输入设备选为 BlackHole 2ch，再在有麦克风回传功能的客户端开启麦克风。如果应用跟随系统默认输入，也可以在启动 Host 前勾选「回传期间临时设为系统默认麦克风」。回传结束后，PiuLink 会在默认输入仍为 BlackHole 时尝试恢复原设备，并保留你随后选用的其他设备。默认输出设备不受影响。macOS 14.2 或更新版本可让支持的客户端确认该虚拟麦克风是否正在被应用使用。

在包含虚拟显示器助手的预览版中，解锁 Mac 并启动 Host 后，可从「本机被控 → 虚拟屏幕（预览）」创建额外屏幕。当前串流获授权后，客户端也可以在「调整当前串流画面」创建临时虚拟屏幕并切换到它。切换回其他屏幕后，可以移除本次会话创建的屏幕。断开会移除会话创建的屏幕，停止 Host 会移除本次运行创建的全部虚拟屏幕。

串流中的「调整当前串流画面」提供统一的**分辨率**与**帧率**选择。当 Mac Host 为正在采集的物理或虚拟屏幕公布兼容模式时，选择分辨率会同步更新主机屏幕与编码画面，原有物理屏幕模式随会话结束自动恢复。镜像屏幕和锁屏会话仅调整编码画面。

会话创建的虚拟屏幕在系统确认支持多个模式时，也可在同一窗口切换分辨率。切换会同时更新编码画面。系统只能创建单模式屏幕时，仍可把它用作串流目标。

Apple Silicon 上运行 macOS 15 或更新版本的 Host 可以提供 HEVC Main10 HDR 串流。Host 会先检查 10 位硬件编码和 HDR 采集配置。使用支持 HDR 的接收设备时，可在客户端串流设置中开启 HDR。

当 VideoToolbox 的试编码确认支持时，Mac Host 会公布 8 位 SDR 或 10 位 HDR 的 HEVC 4:4:4。客户端可在「串流设置」启用「色度采样 4:4:4」，保留小字号彩色文字和界面边缘的色度细节。当前所选 Host 和客户端解码器都需支持相应模式。

AV1 支持 Main8、SDR 和 4:2:0，由 CPU 编码。可在客户端的「串流设置」选择 AV1。分辨率和帧率受 Mac 的实际编码速度限制。

要在串流期间双向同步文字，在启动 Mac Host 前勾选「允许客户端共享文字剪贴板」，并在 Client 的「串流设置」勾选「串流时双向同步文字剪贴板」。Mac 默认关闭这项功能。共享仅在已认证的串流会话中生效，支持纯文本。

同一网络中的已配对设备可用文件传输。手机或平板打开 PiuLink 并连接 Mac 后，在 Mac 的「本机被控 → 文件传输」刷新收件设备，选择文件发送。发到 Mac 的文件保存在「下载 → PiuLink」。第一次保存时如果 macOS 询问是否允许访问“下载”文件夹，请允许。文件接收使用 TCP 48012，单个文件最多 2 GiB。

Windows 同时运行 Host 和 Client 时，Windows Client 可以用 TCP 48013 接收 Mac Host 发来的文件。Mac Host 按已配对设备的证书保存通过局域网协商的接收端口。

收件设备支持文件夹传输时，可在「本机被控 → 文件传输」点「选择文件夹并发送」。Mac Host 会保留目录结构和空目录，完整接收后才在收件箱显示，重名时会加编号。单个文件夹的传输数据最多 16 GiB。

「本机被控 → 远程唤醒」显示当前供电状态的网络访问唤醒设置，以及活动 IPv4 网卡的 MAC 地址。Mac 的网络访问唤醒取决于电源、网卡和网络环境，可在 macOS 的「电池」或「节能」设置中调整。

Mac Host 同时监听 IPv4 和 IPv6。另一台 Mac 可以通过「我的设备 → 发现设备」找到它，也可以手动输入「本机被控」列出的地址。使用链路本地 IPv6 地址时，Bonjour 会使用接收端的网络接口确定地址范围。

「设备授权」默认始终开启，客户端通过连接密码或主机主人批准完成授权。首次连接时，从这台 Mac 的「主机标识」核对客户端显示的标识。选择「仅允许本次」签发单次连接许可，选择「信任此设备」使用本机统一的连接密码确认（未设密码时直接在本机点击确认，不依赖 macOS 开机密码）。在本机可随时查看、复制或重置连接密码（重置无需旧密码）。

启用设备授权后，在「直连邀请」选择客户端可访问的局域网 IPv4 地址，生成两分钟有效的链接。复制链接后，客户端可通过「我的设备」添加这台 Mac。受邀设备仍需通过密码或主机确认。重新生成或撤销会让旧链接失效。

如果接收方在其他网络，先设置连接密码，再选择「创建外部 P2P 邀请」。确认后 PiuLink 会登记这次邀请，服务就绪后可复制。接收方选择「用邀请链接打洞」，首次连接时输入连接密码。外部邀请同样有效两分钟。配对完成后，该连接可向 Mac 发送文件。支持反向传输的手机或平板可在注册文件接收后出现在 Mac 的收件设备列表。撤销邀请、停止 Host 或更改设备授权设置都会关闭相关文件通道。

## 将这台 Mac 作为 Client

1. macOS 12 或更新版本。选择 `osx-arm64`（Apple Silicon）或 `osx-x64`（Intel）包。
2. macOS 原生构建内置支持设备签名的 PiuLinkStream。仅含界面的交叉构建包需要在「串流引擎」里选择同版本的 PiuLinkStream 可执行文件。
3. 解压，将 PiuLink.app 放到“应用程序”。打开「我的设备」，粘贴 Host 复制的直连邀请链接，或填写局域网 IP、Tailscale 地址。新主机默认使用 TCP 48989，旧主机可通过原有记录或明确填写 `地址:47989` 连接。在「我的设备」可单独编辑设备备注。保存后回到「连接」选择电脑和应用。
4. 首次 IP 直连时，与电脑主人核对主机首页的标识。核对后可输入连接密码，或点击「请求主机授权」，由电脑主人在 Host 的「远程连接请求」中确认。只有选择信任的设备可以在后续连接时免密。
5. 「串流设置」可保存所选电脑的画面、音频和输入偏好。配对后可读取 Host 的屏幕列表并为下次连接选屏。Host 和引擎必须支持对应功能。
6. 选择已配对的 PiuLink Host，点击「发送文件到所选电脑」并确认发送。可使用局域网或已连接且支持文件传输的 P2P 邀请。主机使用已有配对授权接收文件。接收端保存到「下载 → PiuLink」后，发送窗口会显示已确认的文件数。
   点「发送文件夹」可向支持目录接收的 Host 发送完整文件夹。此功能也使用已有配对和接收确认。
7. 在「我的设备 → 远程唤醒」选择电脑，从已配对主机读取或手动保存网卡 MAC 地址，再点击「发送唤醒包」。电脑和网卡需支持远程唤醒。

随包接收器默认对通过配对证书验证的局域网 PiuLink 主机使用共享 Rust 引擎，支持 H.264 或 HEVC SDR 和立体声。其他串流模式使用兼容引擎。可在「串流设置」中对每台主机关闭共享 Rust 引擎。

随包接收器收到首个由 VideoToolbox 解码的 H.264 或 HEVC 帧后，若 Host 提供会话画面控制，「远程控制」会显示「调整当前串流画面」。可在此读取当前模式并统一调整分辨率与帧率。

「我的设备 → 发现设备」会查找局域网中的 Bonjour 串流主机，并核对主机返回的服务信息。macOS 请求本地网络权限时，可在「系统设置 → 隐私与安全性 → 本地网络」查看 PiuLink 的权限。[Apple 本地网络隐私说明](https://developer.apple.com/documentation/technotes/tn3179-understanding-local-network-privacy)

主机列表保存于 `~/Library/Application Support/PiuLink/hosts.json`。配对凭据由 Moonlight 管理。窗口关闭不会强制终止已运行的串流。配对等待最多 120 秒，应用列表等待最多 20 秒；失败后可重试。保存文件损坏时会禁止覆盖，需修复该文件后重新启动。

## 构建与发布状态

```sh
python3 apps/macos-client/installers/build-bundle.py ./artifacts/mac-build --runtime osx-arm64
```

原生整合包需要 .NET 8 SDK、Rust、macOS Swift 工具链及 zstd（命令行工具或 Python 的 zstandard 模块）。构建会下载并核对固定版本的 SVT-AV1 包。省略 `--runtime` 会构建 Apple Silicon 和 Intel 两种整合包，需安装 Rust 的 `aarch64-apple-darwin` 与 `x86_64-apple-darwin` 目标。从固定 Moonlight Qt 源码重建 Client 还需要 Xcode、Qt 的 qmake 与 macdeployqt。已有包含相应 Rust 模块的 PiuLinkStream.app 可通过 `--receiver-bundle` 重用。

重用接收器时，可通过 `--opus-archive <Moonlight Qt 检出>/libs/mac/lib/libopus.a` 加入 Host 环绕声编码器。该静态库需要包含所构建的架构。

若默认 SDK 已移除 Qt 6.7.3 使用的 AGL 框架，构建时可将 `SDKROOT` 指向已安装的兼容 macOS SDK，例如 macOS 15.4 SDK。

在 Mac 图形会话中可用随包的两个引擎做同机回环，验证设备授权、音视频传输和设备管理。测试使用临时主机配置，仅绑定到回环地址。运行前请停止正在监听默认端口的 Host。

```sh
python3 apps/macos-client/tests/host-loopback.py ./artifacts/mac-build/osx-arm64/PiuLink.app
```

锁屏时，桌面应用会等待可用的显示器再初始化界面。可以先运行 `PiuLink.app/Contents/MacOS/PiuLink.Mac --probe-host <主机地址>`，使用已有配对读取主机应用列表并输出 JSON。

无活动显示器时，可用构建后的整合包运行同机回环。测试用 Swift 工具链生成画面，通过随包的 Host 和 Client 验证设备授权、应用列表、实际解码和认证后的测试鼠标事件。`--verify-audio` 还会核对 Opus 解码后的左右声道测试音。测试使用随机的本机回环端口、临时配置和内存输入输出，不移动系统鼠标，也不播放测试音。

```sh
python3 apps/macos-client/tests/host-loopback.py ./artifacts/mac-build/osx-arm64/PiuLink.app --headless --verify-audio --verify-session-management --verify-device-management
python3 apps/macos-client/tests/host-loopback.py ./artifacts/mac-build/osx-arm64/PiuLink.app --headless --codec hevc --verify-audio
python3 apps/macos-client/tests/host-loopback.py ./artifacts/mac-build/osx-arm64/PiuLink.app --headless --ipv6 --codec av1 --verify-protected-access
python3 apps/macos-client/tests/host-loopback.py ./artifacts/mac-build/osx-arm64/PiuLink.app --headless --ipv6 --verify-audio --verify-protected-access
python3 apps/macos-client/tests/host-loopback.py ./artifacts/mac-build/osx-arm64/PiuLink.app --headless --ipv6 --codec hevc --verify-hdr --verify-audio --verify-protected-access
python3 apps/macos-client/tests/host-loopback.py ./artifacts/mac-build/osx-arm64/PiuLink.app --headless --audio-config 5.1-surround
python3 apps/macos-client/tests/host-loopback.py ./artifacts/mac-build/osx-arm64/PiuLink.app --headless --audio-config 7.1-surround
```

环绕声测试为每个声道生成不同的测试音，并核对随包客户端解码出的声道顺序。真实设备采集需要另用配有多声道输出的 Mac 验证。

可单独验证 Core Audio 扬声器布局的解析和排序。

```sh
scratch=$(mktemp -d)
xcrun swiftc -swift-version 6 -parse-as-library -O \
  engines/rust/integration/macos-host/SurroundCapture.swift apps/macos-client/tests/SurroundLayout.swift \
  -o "$scratch/SurroundLayout"
"$scratch/SurroundLayout"
```

加入 `--verify-protected-access` 可验证受保护设备授权。测试在临时配置里批准一次，使用许可启动实际串流，并在断开后确认同一启动租约无法重用。

在该命令上再加 `--verify-physical-display-mode` 可模拟显示器，验证未经授权的会话不能修改模式，并验证编码失败时的回滚及会话断开后的恢复。

加入 `--verify-virtual-displays` 可验证获授权的串流创建、切换和移除模拟虚拟屏幕，并确认会话断开后只回收会话创建的屏幕。

在虚拟屏幕测试上再加 `--verify-virtual-display-mode`，可验证分辨率切换、编码失败回滚与单模式回退。

HDR 回环在 Apple Silicon 上分别验证加密控制通道的 HDR 状态，以及收到的画面确实是 10 位 BT.2020 PQ。真实桌面采集与显示器 HDR 输出需要在可用的图形会话中验证。

也可独立运行 Rust Host 的无界面测试。

```sh
cargo test --locked --manifest-path engines/rust/integration/macos-host/Cargo.toml -- --test-threads=1
```

原生构建生成预览 ZIP。本机验证可在构建时传入 `--sign-identity <本机签名身份>`，使用 Apple Development 证书签名，再从「应用程序」启动。首次访问局域网时请允许 PiuLink。正式分发需要 Developer ID 签名和公证。Windows 交叉构建命令 `Build-Mac.ps1` 会生成客户端界面包。

要打包 Host 的虚拟手柄支持，传入 Apple 为 `labs.atipiu.piulink.mac.host` 签发且带有 `com.apple.developer.hid.virtual.device` 授权的 `--host-gamepad-profile <配置文件>`，及该配置文件允许的 `--sign-identity`。默认预览包不含这项授权。

为直接分发的开发预览包加入虚拟屏幕助手时，使用 `--preview-virtual-displays`。该助手依赖 macOS 未公开的接口，运行时会检查接口和桌面会话状态。

打包参考：[Avalonia macOS 部署文档](https://docs.avaloniaui.net/docs/deployment/macos)。

## 依赖

- Avalonia 11.3.19（MIT）及其 NuGet 传递依赖，包括 SkiaSharp；准确版本见源码目录 `src/PiuLink.Mac/packages.lock.json`。
- .NET 8 runtime（MIT）随 self-contained 包分发。
- macOS 本机打包的串流引擎基于 Moonlight Qt（GPLv3）。

设备授权原生扩展位于 `packages/client-core/qt-access`。在含递归子模块的 Moonlight Qt v6.2.0 检出上运行 `python3 packages/client-core/qt-access/prepare.py <moonlight-qt 源码目录>`，再依照该版本的 macOS 构建说明编译。原生包在 Qt 无法签名时使用内置的 Secure Enclave 助手。助手把只能由本机 Secure Enclave 恢复的加密密钥材料存入钥匙串。
