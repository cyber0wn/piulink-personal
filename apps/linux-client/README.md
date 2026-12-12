# PiuLink Linux 客户端

Ubuntu 26.04 x64 的整合包 `piulink-suite_0.1.4-1_amd64.deb` 同时提供控制端和被控端。用 `sudo apt install ./piulink-suite_0.1.4-1_amd64.deb` 安装，然后从应用菜单打开 PiuLink。控制端默认使用随包安装的 `/usr/lib/piulink-client/engine/PiuLink-Stream`，支持 Rust 整帧重组和音视频丢包恢复。被控端首次配置从「PiuLink 串流组件设置」进入。

构建整合包时，用下面的命令准备接收引擎，再把同一 payload 目录传给 `tools/build-linux-deb.py --suite-apps`。源码检出需包含 v6.2.0 的递归子模块，构建环境使用 Ubuntu 26.04 x64、Qt 6、原生媒体开发库、libnss3-dev 和 Rust。

```sh
python3 apps/linux-client/build-engine.py /path/to/moonlight-qt /tmp/piulink-qt-build /path/to/payload
```

## 独立客户端

在 Debian 或 Ubuntu 上，先运行 `dpkg --print-architecture` 确认架构。在下载目录执行与设备匹配的一条命令。

```sh
sudo apt install ./piulink-client_0.1.17-1_amd64.deb
# ARM64 设备
sudo apt install ./piulink-client_0.1.17-1_arm64.deb
```

安装后从应用菜单打开 PiuLink，也可以运行 `piulink-client`。串流引擎 Moonlight Qt 需单独安装。其他发行版可使用下载页的便携压缩包。

在「我的设备」粘贴 Windows Host 的邀请链接，选择「用邀请链接打洞」可强制使用 P2P。同一条链接也会带入自建打洞服务地址。已配对的设备复用原 Moonlight 身份。

Linux 与 macOS 共用 Avalonia 桌面界面和 PiuLink.Client.Core。支持保存多台主机、发现局域网设备、设备授权连接、刷新应用及窗口或全屏串流。在「串流设置」保存每台主机的画面和音频偏好，并在授权后读取可用屏幕。建立连接时会重新检查所选屏幕。

在有图形桌面的 Linux 上安装 Moonlight Qt，使 `moonlight` 在 PATH 中可用，或在串流设置中填写其可执行文件的绝对路径。解压后运行 `./PiuLink/PiuLink.Linux`。添加局域网或 Tailscale 地址，完成设备授权连接，然后刷新应用。配置默认保存在 `~/.config/piulink`，日志在 `~/.local/state/piulink/logs`。

使用随包接收引擎连接后，可回到 PiuLink 首页点击「共享本机麦克风」。系统默认输入由 `/usr/bin/parec`（Debian/Ubuntu 的 `pulseaudio-utils`）读取，需要运行 PulseAudio 或 PipeWire-Pulse。远端已配对的 PiuLink Host 须为本次串流启用虚拟输入。界面收到远端写入回执后显示共享中，可随时点击停止。

本机装有 PiuLink Linux Host 时，可在「文件传输」中向配对的手机或平板发送多个文件。串流期间也能单独打开传输窗口。停止发送或传输中断后，保留窗口，点「继续发送剩余」即可从首个未收到保存回执的文件开始。点「结束这批」可以重新选择收件人和文件。Linux Host 0.1.2 起可查看每台设备的文件授权状态。

用 .NET 8 SDK 和 Python 3 从仓库根目录构建自包含压缩包。构建默认面向 x86-64，也可传 `--runtime linux-arm64`。

```sh
python3 apps/linux-client/build.py --output artifacts/linux-client
```

键盘按键映射使用 PiuLink 接收引擎，设置入口在客户端的串流设置。便携版构建时可以通过 `--engine-payload /path/to/payload` 加入对应架构的接收引擎。
