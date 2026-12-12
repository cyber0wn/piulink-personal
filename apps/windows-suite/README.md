# Windows 整合版

整合版支持 Windows 10 1809（内部版本 17763）及以上的 64 位 Windows。使用同一个整合版 EXE 安装、升级和修复。开始菜单和桌面的「PiuLink」打开 Rust 控制端。左栏选择设备，右侧进入远端桌面或传输文件。「允许连接本机」打开本机接收连接和邀请，「连接设置 → 整合端设置」打开本机服务及更新设置。发起连接后，同一套 PiuLink 窗口显示初始化、取消和失败提示，串流成功后可保留窗口或按配置进入全屏。

首次安装时，点击安装器中的「选项」可更改安装位置。请选择固定本地磁盘上仅管理员可修改的程序目录。所选目录不符合要求时，可以在安装器里确认改用 Program Files 下的默认位置。Host 和 Client 分别安装在所选目录下的 `PiuLink Host` 和 `PiuLink Client` 子目录中。升级和修复会检查并沿用已安装的位置。

Rust 整合版会安装控制端和被控端。安装会保留独立 Sunshine 的服务和配置。如果独立 Sunshine 仍可启动且可能占用串流端口，PiuLink 的串流服务会等待，用户可在「本机服务与诊断」查看原因。停用或卸载独立 Sunshine 后，PiuLink 会自动尝试启动引擎。服务已停止、可访问的本地磁盘上也缺少其程序时，PiuLink 会把它视为残留注册并继续启动。旧版 PiuLink 若和独立 Sunshine 共用服务名，需要先核对服务归属。

Windows 对外同时提供整合 EXE、被控端 MSI 和控制端 MSI，安装及维护界面使用简体中文。需要两端时可直接安装整合 EXE。单独安装被控端 MSI 后，从开始菜单打开「PiuLink 被控端」。MSI 可用于企业分发或单独修复组件。

如果安装报告 PiuLinkRustStream 无法启动，请保留整合安装日志及 Host MSI 日志，并核对 Windows「系统」事件日志中同一时间的 Service Control Manager 记录。整合版可用 `/log` 指定日志位置。`0x80070643` 是安装失败的汇总码，服务的具体失败原因要从上述日志核对。

从 0.2.226 起，整合包使用独立 Rust Host。构建 Host MSI 时，用 `PiuLinkRustEngineDirectory` 指向完整的 Rust 运行时，包含 AMF 和 QSV 编码组件及对应源码。套件构建会校验服务名 `PiuLinkRustStream`，并拒绝混入 Sunshine 的安装载荷。升级后的 Rust Host 首次启动时会检查已有身份和配对资料。
从 0.2.228 起，Rust Host 的主编码器使用[专用 FFmpeg 构建](../../engines/rust/host/primary-codecs/README.md)。安装器同时携带主编码器构建配方、第三方许可、x264/x265 源码，以及与 AMD/Intel 编码器共用的 FFmpeg 源码归档。


构建好 Rust Host MSI 和 x64 Client MSI 后，从仓库根目录运行以下命令。

```powershell
./apps/windows-suite/Build-WindowsSuite.ps1 -HostMsi <Host.msi> -ClientMsi <Client.msi>
```

包含 PiuLink 虚拟麦克风的整合版在构建 Host MSI 时传入 `-p:PiuLinkMicrophonePackage=<微软签名驱动目录>`。该目录需要包含配套签名的 INF、SYS 和 CAT，验证方式见[虚拟麦克风驱动说明](../windows-host/audio-driver/README.md)。构建和核对整合版时都加上 `-WithMicrophone`。

虚拟显示驱动可通过 `-p:PiuLinkVirtualDisplayPackage=<微软签名驱动目录>` 放入安装包，构建和核对整合版时加上 `-WithVirtualDisplay`。Host MSI 在缺少 MttVDD 时注册并启动 PiuLink 管理的显示适配器。设备注册与绑定待使用微软签名包在干净的 Windows 上验收。签名要求和复现步骤见[虚拟显示驱动说明](../windows-host/display-driver/README.md)。

生成的 EXE 支持离线安装。当前 Rust 整合版直接嵌入对外发布的两份 MSI，整合安装和单独安装使用相同的产品标识，可用相同的 MSI 修复对应组件。旧版无签名媒体仍支持共享 CAB 打包。

整合版默认沿用 Host 的版本号。单独更新 Client 或整合版封装时，可通过 `-SuiteVersion` 指定递增的版本号。0.2.136 使用 Host 0.2.135 与 Client 0.2.36，两份原始 MSI 合计 180.3 MiB，整合版 EXE 为 118.5 MiB。

以下命令从整合版还原两端的安装媒体，对比原始 MSI 的安装表，再通过 Windows Installer 管理安装核对每个文件的路径和 SHA-256。验证目录须是一个新目录，测试日志保存在其中。

```powershell
./apps/windows-suite/Test-WindowsSuite.ps1 -Bundle <Suite.exe> -HostMsi <Host.msi> -ClientMsi <Client.msi> -WorkDirectory <新目录>
```

从整合版 0.2.140 起，构建环境需要 CMake、Visual Studio 2022 的 MSVC x64 工具和 Windows SDK。还原项目时会取得与 WiX 6 配套的引导程序头文件。

升级或修复成功后，整合版安装器会恢复在更新前已经运行的组件。卸载时会关闭组件，并检查当前用户指向已移除主机程序的开机启动项。

升级时，如果 Windows Installer 判定已安装的 Host 或 Client 比套件中的对应 MSI 更新，同时 Burn 计划卸载旧套件，安装器会在执行变更前取消计划。安装日志中的 `PiuLink suite upgrade stopped before applying changes` 会指出需要更新的组件。重新构建时，该组件的 MSI 版本应等于或高于已安装版本。

## 卸载与清理

打开「帮助与更新 → 卸载与清理」。工具会调用已安装整合版的卸载程序，随后移除 Windows 为当前及旧版 PiuLink 接收程序创建的入站放行记录，并复查进程、服务、启动项和主程序。Windows 可能会请求管理员确认。清理防火墙记录和清理个人数据可以分别进行。第三方工具若只删了应用列表记录，清理工具还会查询 Windows Installer 里的主机和客户端组件。原卸载缓存损坏时，可以用对应版本的完整安装包修复后再卸载。

卸载默认保留配置和配对。第二步可选择删除当前用户的设置、保存的电脑、客户端身份、待发送文件和更新缓存。主机配对、备份和显示恢复记录会保留。开发者可运行 `PiuLink-Cleanup.ps1 -Inspect` 查看当前安装状态。

## Windows Sandbox development checks

Run Windows candidate installations and service tests in Windows
Sandbox. Use New-WindowsSandboxCheck.ps1 with the suite EXE and an
empty work location. Open the generated WSB once Windows Sandbox
is available. Its sign-in command runs the installer with restart
suppressed and verifies the installed version, automatic Rust service
and its process replacement after a service restart. First-run identity
creation, authorization and a desktop stream are separate guest checks.

The configuration mounts the package and test script read-only. A
separate empty results folder receives the installer log and JSON
receipt. The default check keeps the guest network disabled. Keep local Host
accounts, saved pairings and production credentials outside the mapped
folders. Treat guest display and network tests as guest results.
