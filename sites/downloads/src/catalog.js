export const repository = "https://github.com/ATIpiu/PiuLink-Community";
export const edition = {
  date: "2026-12-11",
  displayDate: "2026.12.11",
  channel: "Windows Rust 串流主线",
};

function published(tag, file) {
  return `${repository}/releases/download/${tag}/${file}`;
}
export function unixDownload(file) {
  return published("linux-client-0.1.19", file);
}

export const platforms = [
  {
    id: "windows",
    name: "Windows",
    packages: [
      {
        id: "win-suite",
        title: "Windows 整合版",
        role: "windows",
        description: "包含控制端和被控端。支持普通远控和仅观看的远程演示。演示访客可以通话、聊天和申请控制。",
        version: "0.2.289",
        arch: "x64",
        format: "EXE",
        bytes: 87534201,
        url: published("windows-0.2.289", "PiuLink-Windows-0.2.289-win-x64.exe"),
      },
    ],
  },
  {
    id: "android",
    name: "Android",
    packages: [
      {
        id: "android-client",
        title: "通用版（推荐）",
        role: "mobile",
        description: "适合手机和平板。串流之外，也可以从系统分享菜单向已配对的电脑发送文件。",
        version: "0.3.385",
        arch: "通用",
        format: "APK",
        bytes: 28238292,
        url: published("android-0.3.385", "PiuLink-Android-0.3.385-nonRoot-universal-release.apk"),
      },
      {
        id: "android-arm64",
        title: "ARM64 精简版",
        role: "mobile",
        description: "仅含 arm64-v8a，适合 64 位 ARM 设备。与通用版提供相同的串流快捷键。",
        version: "0.3.385",
        arch: "ARM64",
        format: "APK",
        bytes: 9361899,
        url: published("android-0.3.385", "PiuLink-Android-0.3.385-nonRoot-arm64-v8a-release.apk"),
      },
    ],
  },
  {
    id: "macos",
    name: "macOS",
    packages: [
      {
        id: "mac-arm64", title: "Apple Silicon 控制端", role: "client",
        description: "适用于 M 系列 Mac，内置串流接收引擎和直连工具。",
        version: "0.1.32", arch: "ARM64", format: "ZIP", bytes: 74860683,
        url: published("macos-0.1.32", "PiuLink-Mac-0.1.32-osx-arm64-unsigned.zip"),
      },
      {
        id: "mac-x64", title: "Intel 控制端", role: "client",
        description: "适用于 Intel Mac，内置串流接收引擎和直连工具。",
        version: "0.1.32", arch: "x64", format: "ZIP", bytes: 81925930,
        url: published("macos-0.1.32", "PiuLink-Mac-0.1.32-osx-x64-unsigned.zip"),
      },
    ],
    note: "应用未签名、未公证。已在 macOS 构建机验证接收器可启动，个人 Mac 的桌面与音频尚待实测。",
    source: repository + "/tree/macos-0.1.32/apps/macos-client",
  },
  {
    id: "ios",
    name: "iOS",
    packages: [
      {
        id: "ios-client",
        title: "iPhone / iPad 控制端",
        role: "mobile",
        description:
          "适用于 iOS / iPadOS 15 及以上。下载后须自行签名才能安装。",
        version: "0.1.19",
        arch: "ARM64",
        format: "IPA",
        bytes: 6264726,
        url: published("ios-0.1.19", "PiuLink-iOS-0.1.19-arm64-unsigned.ipa"),
      },
    ],
    testNote: "iPhone 模拟器已验证桌面画面、声音和键鼠输入。实体 iPhone 和 iPad 尚未实测。",
    note: "支持 IP 直连和主机授权。VoiceOver 可读出带封面的应用名称。",
    source: repository + "/tree/ios-0.1.19/apps/ios-client",
  },
  {
    id: "harmony",
    name: "鸿蒙",
    packages: [
      {
        id: "harmony-client", title: "鸿蒙原生控制端", role: "mobile",
        description: "可通过 IP 核对主机并请求授权。真机安装前需自行签名。",
        version: "0.1.22", arch: "ARM64 / x86_64", format: "HAP", bytes: 33118678,
        url: published("harmony-0.1.22", "PiuLink-HarmonyOS-0.1.22-unsigned.hap"),
      },
    ],
    testNote: "已在 HarmonyOS 6.1.1 手机模拟器验证自定义视频尺寸及重启保存。鸿蒙实体设备尚待验证。",
    source: repository + "/tree/harmony-0.1.22/apps/harmony-client",
  },
  {
    id: "linux",
    name: "Linux",
    packages: [
      {
        id: "linux-suite",
        title: "整合版",
        role: "linux",
        description: "Ubuntu 26.04 x64。控制端内置 Rust 接收引擎，被控端首次设置需联网。",
        version: "0.1.8",
        arch: "Ubuntu 26.04 x64",
        format: "DEB",
        bytes: 65172288,
        url: published("linux-client-0.1.19", "piulink-suite_0.1.8-1_amd64.deb"),
      },
      {
        id: "linux-x64",
        title: "控制端",
        role: "client",
        description: "适用于 Intel 或 AMD 64 位桌面设备。",
        version: "0.1.19",
        arch: "x64",
        format: "DEB",
        bytes: 38488972,
        url: published("linux-client-0.1.19", "piulink-client_0.1.19-1_amd64.deb"),
        portable: {
          format: "TAR.GZ",
          bytes: 46479858,
          url: published("linux-client-0.1.19", "PiuLink-Client-0.1.19-linux-x64.tar.gz"),
        },
      },
      {
        id: "linux-arm64",
        title: "控制端",
        role: "client",
        description: "适用于 ARM 64 位桌面设备。",
        version: "0.1.32",
        arch: "ARM64",
        format: "DEB",
        bytes: 32388244,
        url: published("linux-client-0.1.32", "piulink-client_0.1.32-1_arm64.deb"),
        portable: {
          format: "TAR.GZ",
          bytes: 43385107,
          url: published("linux-client-0.1.32", "PiuLink-Client-0.1.32-linux-arm64.tar.gz"),
        },
      },
      {
        id: "linux-host",
        title: "被控端",
        role: "host",
        description: "适用于 Ubuntu 26.04 x64 电脑，支持通过直连隧道接收文件。",
        version: "0.1.12",
        arch: "x64",
        format: "DEB",
        bytes: 3627740,
        url: published("linux-host-0.1.12", "piulink-host_0.1.12-1_amd64.deb"),
        portable: {
          format: "TAR.GZ",
          bytes: 4271569,
          url: published("linux-host-0.1.12", "PiuLink-Host-0.1.12-ubuntu26.04-x64.tar.gz"),
        },
      },
    ],
    note: "Ubuntu 26.04 x64 可用 apt 安装整合版，控制端可直接从应用菜单启动。独立控制端内置接收引擎，使用 Ubuntu 26.04 系统库构建。Ubuntu 26.04 x64 被控端安装后，请用桌面用户运行 piulink-host-setup-user 配置运行环境。",
    source: repository + "/tree/main/apps/linux-suite",
  },
];

export function platformFor(userAgent, touchPoints = 0) {
  if (/OpenHarmony|HarmonyOS NEXT/i.test(userAgent)) return "harmony";
  if (/Android/i.test(userAgent)) return "android";
  if (
    /iPhone|iPad|iPod/i.test(userAgent) ||
    (/Macintosh/i.test(userAgent) && touchPoints > 1)
  )
    return "ios";
  if (/Windows NT/i.test(userAgent)) return "windows";
  if (/Macintosh|Mac OS X/i.test(userAgent)) return "macos";
  if (/Linux/i.test(userAgent) && !/CrOS/i.test(userAgent)) return "linux";
  return null;
}
