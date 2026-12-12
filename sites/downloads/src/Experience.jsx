import React, { useEffect, useLayoutEffect, useRef, useState } from "react";
import "@fontsource-variable/geist";
import "@fontsource/instrument-serif/latin-400-italic.css";
import { edition, platformFor, platforms, repository } from "./catalog.js";
import { MirrorLink } from "./MirrorLink.jsx";
import { MIRRORS, MirrorProvider, useMirrors } from "./mirrors.jsx";
import { Icon } from "./Icons.jsx";
import { LunarStage } from "./LunarStage.jsx";
import { Announcements } from "./Announcements.jsx";
import { recommendDevice } from "./device.js";
import { usePackageMotion, useSceneMotion } from "./sceneMotion.js";
import "./motion.css";

const system = platformFor(navigator.userAgent, navigator.maxTouchPoints);
const requested = new URLSearchParams(location.search).get("platform");
const initial =
  platforms.find((p) => p.id === requested)?.id ?? system ?? "windows";
const base = import.meta.env.BASE_URL;

function Brand() {
  return (
    <span className="brand">
      <img src={base + "piulink.svg"} alt="" />
      PiuLink
    </span>
  );
}

function HeroRouteHint() {
  const { mode, results, probing, activeMirror } = useMirrors();
  const entry = results[activeMirror.id];
  let summary;
  if (activeMirror.direct) {
    summary = "GitHub 官方直连";
  } else if (entry?.status === "ok" && typeof entry.ms === "number") {
    summary = `${activeMirror.name}（${entry.ms} ms）`;
  } else if (mode === "auto" && probing) {
    summary = `${activeMirror.name}（测速中…）`;
  } else {
    summary = activeMirror.name;
  }
  return (
    <p className="hero-route" aria-live="polite">
      <span>下载线路：{summary}</span>
      <a href="#mirror-selector">切换镜像 / 测速</a>
    </p>
  );
}

function MirrorSelector() {
  const {
    mode,
    setMode,
    results,
    probing,
    fastestMirror,
    activeMirror,
    runSpeedTest,
  } = useMirrors();

  function summaryText() {
    if (probing && mode === "auto") {
      if (fastestMirror) {
        return `测速中 · 暂选最快：${fastestMirror.name}（${results[fastestMirror.id]?.ms} ms）`;
      }
      return "正在测速并自动选择最快镜像…";
    }
    if (activeMirror.direct) {
      return mode === "direct"
        ? "当前已手动选择：GitHub 官方直连"
        : "镜像暂不可达，已自动回退：GitHub 官方直连";
    }
    const ms = results[activeMirror.id]?.ms;
    const msPart = typeof ms === "number" ? ` · ${ms} ms` : "";
    return mode === "auto"
      ? `自动最快 · ${activeMirror.name}${msPart}`
      : `手动选择 · ${activeMirror.name}${msPart}`;
  }

  function badgeFor(mirror) {
    if (mirror.direct) {
      return { text: "官方", cls: "mirror-ms official" };
    }
    const entry = results[mirror.id];
    if (!entry || entry.status === "idle" || entry.status === "probing") {
      return { text: "测速中", cls: "mirror-ms" };
    }
    if (entry.status === "error" || typeof entry.ms !== "number") {
      return { text: "不可用", cls: "mirror-ms fail" };
    }
    const cls =
      entry.ms < 900
        ? "mirror-ms fast"
        : entry.ms < 2000
          ? "mirror-ms mid"
          : "mirror-ms slow";
    return { text: `${entry.ms} ms`, cls };
  }

  return (
    <div id="mirror-selector" className="mirror-bar">
      <div className="mirror-bar-head">
        <div className="mirror-bar-title">
          <strong>下载加速镜像</strong>
          <span className="mirror-summary" aria-live="polite">
            {summaryText()}
          </span>
        </div>
        <button
          type="button"
          className="mirror-retest"
          disabled={probing}
          onClick={runSpeedTest}
        >
          {probing ? "测速中…" : "重新测速"}
        </button>
      </div>
      <div
        className="mirror-list"
        role="radiogroup"
        aria-label="选择下载镜像"
      >
        <button
          type="button"
          role="radio"
          aria-checked={mode === "auto"}
          className="mirror-chip"
          onClick={() => setMode("auto")}
        >
          <span>自动最快</span>
          {fastestMirror && typeof results[fastestMirror.id]?.ms === "number" && (
            <span className="mirror-ms fast">
              {results[fastestMirror.id].ms} ms
            </span>
          )}
        </button>
        {MIRRORS.map((m) => {
          const badge = badgeFor(m);
          const isAutoActive =
            mode === "auto" && activeMirror.id === m.id;
          return (
            <button
              key={m.id}
              type="button"
              role="radio"
              aria-checked={mode === m.id}
              className={
                "mirror-chip" + (isAutoActive ? " is-active-auto" : "")
              }
              title={m.host}
              onClick={() => setMode(m.id)}
            >
              <span>{m.name}</span>
              <span className={badge.cls}>{badge.text}</span>
            </button>
          );
        })}
      </div>
      <p className="mirror-note">
        所有加速镜像均在浏览器内完成 SHA-256 校验，确保与 GitHub 官方发布包完全一致；点击任意线路可手动切换。
      </p>
    </div>
  );
}

function Stars() {
  // Deterministic coordinates keep the sky stable through tab changes.
  let state = 19317;
  const random = () => {
    state = (state * 16807) % 2147483647;
    return state / 2147483647;
  };
  return (
    <svg
      className="star-sheet"
      viewBox="0 0 1440 550"
      preserveAspectRatio="xMidYMid slice"
      aria-hidden="true"
    >
      {Array.from({ length: 117 }, (_, i) => (
        <circle
          key={i}
          cx={random() * 1440}
          cy={random() * 550}
          r={0.38 + random() * 0.82}
          opacity={0.14 + random() * 0.55}
          className={i % 15 === 0 ? "spark" : undefined}
        />
      ))}
    </svg>
  );
}
const stars = <Stars />;

function Hero({ selected, setSystem, playFilm }) {
  const title = useRef(null);
  const [device, setDevice] = useState(() =>
    recommendDevice(
      navigator.userAgent,
      navigator.maxTouchPoints,
      navigator.userAgentData || {},
    ),
  );
  useEffect(() => {
    let mounted = true;
    navigator.userAgentData
      ?.getHighEntropyValues?.(["architecture", "bitness", "wow64"])
      .then((hints) => {
        if (mounted)
          setDevice(
            recommendDevice(
              navigator.userAgent,
              navigator.maxTouchPoints,
              hints,
            ),
          );
      })
      .catch(() => {});
    return () => {
      mounted = false;
    };
  }, []);
  const [paused, setPaused] = useState(false);
  const downloadLabel = device.file?.id === "linux-suite" ? "下载 Linux 整合版"
    : device.id === "windows" ? "下载 Windows 整合版"
    : device.id === "android" ? "下载 Android 通用版" : device.id === "ios" ? "下载未签名 IPA" : `下载 ${device.name} 版`;

  const [reduced, setReduced] = useState(
    () => matchMedia("(prefers-reduced-motion: reduce)").matches,
  );
  useEffect(() => {
    const query = matchMedia("(prefers-reduced-motion: reduce)");
    const update = () => setReduced(query.matches);
    query.addEventListener("change", update);
    return () => query.removeEventListener("change", update);
  }, []);
  return (
    <section
      className={"hero" + (paused ? " paused" : "")}
      aria-labelledby="title"
    >
      <div className="hero-atmosphere" />
      {stars}
      <Announcements onDismiss={() => title.current?.focus({ preventScroll: true })} />
      <div className="wrap hero-layout">
        <div className="sky-motion">
          <LunarStage selected={selected} paused={paused} />
        </div>
        <div className="terrain-window" aria-hidden="true">
          <img className="terrain" src={base + "lunar-horizon.webp"} alt="" />
        </div>
        <div className="hero-copy">
          <h1 ref={title} id="title" tabIndex={-1} aria-label="PiuLink 下载中心">
            <span className="letter-mask" aria-hidden="true">
              <span className="title-word">Piu</span>
              <em className="title-word">Link</em>
            </span>
          </h1>
          <p className="hero-description">用手边的设备，连接远处的电脑。</p>
          <div className="hero-actions">
            {device.file ? (
              <MirrorLink
                className="primary-button"
                file={device.file}
                aria-label={`${downloadLabel}，${device.detail}`}
              >
                <span>
                  {downloadLabel}
                </span>
                <span className="button-arrow">
                  <Icon name="download" size={16} />
                </span>
              </MirrorLink>
            ) : (
              <a
                className="primary-button"
                href="#downloads"
                onClick={() => system && setSystem(system)}
              >
                <span>查看可用安装包</span>
                <span className="button-arrow">
                  <Icon name="down" size={16} />
                </span>
              </a>
            )}
            <span className="device-match" aria-live="polite">
              <strong>{device.file ? `v${device.file.version}` : device.name}</strong>
              <small>{device.detail}{device.file?.bytes && ` · ${(device.file.bytes / 1048576).toFixed(1)} MiB`}</small>
            </span>
          </div>
          {device.file && <HeroRouteHint />}
          <div className="quark-alternative">
            <a href="https://pan.quark.cn/s/90799fc7723a">网速慢？前往夸克网盘下载</a>
            <span>网盘提供安装包归档，请优先选择适合设备的最新版本。</span>
          </div>
          <a className="watch-link" href="#film" onClick={playFilm}>
            <span className="watch-icon" aria-hidden="true">▶</span>
            观看产品短片 <time dateTime="PT1M3S">1:03</time>
          </a>
        </div>
        {!reduced && (
          <button
            className="motion-switch"
            type="button"
            aria-label={paused ? "播放月球动画" : "暂停月球动画"}
            title={paused ? "播放月球动画" : "暂停月球动画"}
            onClick={() => setPaused((v) => !v)}
          >
            <svg
              viewBox="0 0 20 20"
              width="13"
              height="13"
              fill="currentColor"
              aria-hidden="true"
            >
              {paused ? (
                <path d="m6 3 10 7-10 7z" />
              ) : (
                <path d="M5 4h3v12H5zm7 0h3v12h-3z" />
              )}
            </svg>
          </button>
        )}
      </div>
    </section>
  );
}

function ProductFilm({ player }) {
  return (
    <section id="film" className="wrap film-section" aria-labelledby="film-title">
      <div className="film-copy">
        <h2 id="film-title">PiuLink 产品短片</h2>
        <p>在客厅用电视接着玩，出门用手机回到桌面。看同一台电脑如何在几块屏幕之间切换。</p>
        <span className="film-meta">1 分 03 秒 · 中文旁白与字幕</span>
      </div>
      <video
        ref={player}
        className="film-player"
        aria-labelledby="film-title"
        controls
        playsInline
        preload="none"
        width="1920"
        height="1080"
        poster={base + "media/film-poster.jpg"}
      >
        <source src={base + "media/piulink-film.mp4"} type="video/mp4" />
        <track kind="captions" srcLang="zh-CN" label="简体中文" src={base + "media/piulink-zh.vtt"} />
        <a href={base + "media/piulink-film.mp4"}>打开 MP4 视频</a>
      </video>
    </section>
  );
}

function PackageRow({ item, platform }) {
  const alternate = item.portable || item.standard;
  const [variant, setVariant] = useState("default");
  const file = variant === "alternate" ? alternate : item;
  const size = (file.bytes / 1048576).toFixed(1) + " MiB";
  return (
    <li className="package-row">
      <div className="package-info">
        <div className="package-title">
          <span className="package-icon" aria-hidden="true"><Icon name={item.role} size={19} /></span>
          <h3>{item.title}</h3>
        </div>
        <p>{item.description}</p>
        <div className="package-meta">
          <span>v{item.version}</span><span>{item.arch}</span><span>{size}</span>
        </div>
        {alternate && (
          <label className="package-variant">
            <span>文件</span>
            <select value={variant} onChange={event => setVariant(event.target.value)} aria-label={item.title + "文件类型"}>
              <option value="default">{item.standard ? "精简安装包" : "DEB 安装包"}</option>
              <option value="alternate">{item.standard ? "标准安装包" : "便携压缩包"}</option>
            </select>
          </label>
        )}
      </div>
      <div className="package-actions">
        <MirrorLink key={file.url} file={file} className="file-link" aria-label={`下载 ${platform} ${item.title} ${item.arch} ${file.format}`}>
          <Icon name="download" size={16} /><span>下载 {file.format}</span>
        </MirrorLink>
      </div>
    </li>
  );
}

function Downloads({ selected, setSystem }) {
  const content = useRef(null);
  usePackageMotion(content, selected);
  useLayoutEffect(() => {
    const deck = content.current;
    const panel = deck.querySelector('[role="tabpanel"]:not([hidden])');
    const resize = () => {
      deck.style.height =
        Math.ceil(panel.getBoundingClientRect().height) + "px";
    };
    resize();
    const observer = new ResizeObserver(resize);
    observer.observe(panel);
    return () => observer.disconnect();
  }, [selected]);
  function move(event, index) {
    const count = platforms.length;
    const next = {
      ArrowRight: (index + 1) % count,
      ArrowLeft: (index + count - 1) % count,
      Home: 0,
      End: count - 1,
    }[event.key];
    if (next === undefined) return;
    event.preventDefault();
    const id = platforms[next].id;
    setSystem(id);
    document.getElementById("tab-" + id).focus();
  }
  return (
    <section
      id="downloads"
      className="wrap downloads"
      aria-labelledby="downloads-title"
    >
      <div className="download-heading">
        <h2 id="downloads-title">按平台下载</h2>
        <div className="release">
          {edition.channel}
          <span> / </span>
          <time dateTime={edition.date}>{edition.displayDate}</time>
        </div>
        <a href="#changelog">
          更新记录 <Icon name="down" size={13} />
        </a>
      </div>
      <div className="platform-picker">
        <MirrorSelector />
        <div
          className="platform-rail"
          role="tablist"
          aria-label="下载平台"
        >
          
          {platforms.map((p, i) => (
            <button
              key={p.id}
              id={"tab-" + p.id}
              role="tab"
              aria-selected={selected === p.id}
              aria-controls={"panel-" + p.id}
              tabIndex={selected === p.id ? 0 : -1}
              onClick={() => setSystem(p.id)}
              onKeyDown={(e) => move(e, i)}
            >
              <Icon name={p.id} size={17} />
              {p.name}
            </button>
          ))}
        </div>
        <div ref={content} className="package-deck">
          {platforms.map((p) => (
            <div
              key={p.id}
              id={"panel-" + p.id}
              role="tabpanel"
              aria-labelledby={"tab-" + p.id}
              hidden={selected !== p.id}
            >
              {selected === p.id && (
                <>
                  {p.testNote && (
                    <p className="apple-preview-note">{p.testNote}</p>
                  )}
                  {p.packages.length > 0 && (
                    <ul>
                      {p.packages.map((item) => (
                        <PackageRow
                          key={item.id}
                          item={item}
                          platform={p.name}
                        />
                      ))}
                    </ul>
                  )}
                  {p.note && (
                    <p className="package-note">
                      {p.note}
                      {p.source && (
                        <>
                          {" "}
                          <a href={p.source}>源码与构建说明</a>
                        </>
                      )}
                    </p>
                  )}
                </>
              )}
            </div>
          ))}
        </div>
      </div>
    </section>
  );
}

const updates = [
  {
    title: "全端同步更新（Windows 0.2.285 / Android 0.3.382 / macOS & Linux ARM64 0.1.31）：全端网络唤醒（WoL）修复、P2P 直连与准备桌面提速、Android 菜单与删除设备修复",
    tag: "windows-0.2.285",
    date: "2026-12-09",
    changes: [
      "修复全平台 Wake-on-LAN 网络唤醒漏洞：Windows / macOS / Linux / Android 改为枚举所有物理网卡绑定源地址并双发受限广播与子网定向广播（绕过 VPN / TUN / 虚拟网卡拦截），补全 Echo 端口 7 与全零/组播 MAC 校验；Windows 客户端接入配对 /serverinfo 自动补全持久化 MAC，macOS 解除邀请链接设备局域网唤醒拦截，Linux/便携 Host 停止返回全零 MAC。",
      "大幅压缩 P2P v3 打洞与 Android「准备桌面/连接」耗时：STUN DNS 与多网卡探测改为并发并与 IPv6/UPnP 竞速（缩短阶段延迟、放宽零 RTT 锚点有效期至 1500ms、v3 超时不再回退重跑旧 v2 ICE）；Android 为 P2P 隧道同步预热显示清单与桌面目录，并行化接入许可与清单请求并优先命中本地 applist 缓存。",
      "修复 Android 主页设备弹窗「三个点」全菜单选项及移除设备点击无响应问题（移除 #p-modal 上阻断事件委托的 stopPropagation），并修复删除设备后后台轮询线程竞态写回导致设备复活的问题。",
    ],
  },
  {
    title: "全端同步更新（Windows 0.2.284 / Android 0.3.381 / macOS & Linux ARM64 0.1.30）：锁屏无感自动解锁、修复「忘记了我的 PIN」断连、macOS/Linux 锁屏输入增强",
    tag: "windows-0.2.284",
    date: "2026-12-09",
    changes: [
      "修复 Windows 11 锁屏点击「忘记了我的 PIN」或触发 Winlogon / Default / CloudExperienceHost 桌面切换时导致软控崩溃/断连问题：DXGI 复制会话失效后保持 NVENC 保活并自动重开设备采集、GDI 安全桌面捕获无视编码档位常驻兜底，并放宽安全桌面恢复超时至 15s。",
      "全端新增「锁屏无感唤醒（自动解锁）」功能：控制端使用系统原生安全存储（Windows DPAPI / Android Keystore AES-GCM / macOS Keychain / Linux 0600 密钥）按设备独立加密保存解锁密码，远控锁屏电脑时通过配对 mTLS 自动唤醒并输入密码回车解锁，未锁屏桌面零输入。",
      "macOS 与 Linux 被控端同步支持锁屏密码输入与无感唤醒（参考 CrossDesk）：macOS 通过 CGSSessionScreenIsLocked 与硬件键码 + Shift 唤醒实现安全输入；Linux 补全 X11 交互按键映射，新增 GNOME/GDM sd-bus 原生 PAM 解锁与非 GNOME X11 xdotool stdin 回退，并兼容 Linux Companion 48011 端口。",
    ],
  },
  {
    title: "全端同步更新（Windows 0.2.283 / Android 0.3.380 / macOS & Linux ARM64 0.1.29 / iOS 0.1.19）：锁屏唤醒与安全桌面串流、开机预登录串流、主页 AI 诊断与反馈入口",
    tag: "windows-0.2.283",
    date: "2026-12-09",
    changes: [
      "修复 Windows 锁屏/息屏状态无法唤醒屏幕、Win+L 锁屏桌面黑屏或拒绝访问（ERROR_ACCESS_DENIED）以及开机未登录前（winsta0\\Winlogon）无法发起串流问题：新增 SYSTEM 级安全桌面采集代理（PiuLinkSecureCapture）、无条件屏幕唤醒指令与预登录 TCP 48011 设备陪伴监听，解锁瞬间自动无缝切回用户态采集。",
      "全平台被控端主页新增「AI 导出诊断 Skill」指引提示（内置自动上传脱敏日志能力，上传前先展示预览并征求用户同意与隐私检查）；全平台控制端（Windows / macOS / Linux / Android / iOS）主页直接放置「上传日志反馈」快捷入口。",
      "修复 Windows Host 升级后安装目录缺失 piulink-host.exe 的文件版本递减问题（FileVersion=1.0.283.0），确保开箱即可通过 CLI 与 AI 诊断 Skill 自检。",
    ],
  },
  {
    title: "全端同步更新（Windows 0.2.282 / Android 0.3.379 / macOS & Linux ARM64 0.1.28 / iOS 0.1.18 / 鸿蒙 0.1.22）：v3 NAT 打洞、凭据自愈与设置密码修复、Android 移除设备修复",
    tag: "windows-0.2.282",
    date: "2026-12-09",
    changes: [
      "全原生平台升级 v3 NAT 打洞引擎：支持 1 RTT NAT 类型精判、UPnP/PCP/NAT-PMP 端口映射、IPv6 双栈竞速、零 RTT 端口预测、DualPredict 与受限生日攻击，并与旧版 v2 服务端/客户端无缝向后兼容。",
      "修复 Windows 被控端管理凭据缺失或与 state.json 不匹配导致「设置连接密码一直报错」与「开启邀请卡死」问题：引擎启动时自动对账恢复凭据，服务异常停摆或端口未监听时自动拉起自愈并修正 piulink-host 诊断版本号。",
      "修复弱网及 EasyTier 等虚拟组网（CGNAT 100.64.0.0/10）下 RTSP 握手超时与 MTU 问题（#23）；修复 Android 移除设备后被 mDNS 与后台轮询重新拉回问题，补全 Android/iOS 崩溃与断线诊断信息。",
    ],
  },
  {
    title: "全端同步更新（Windows 0.2.281 / Android 0.3.378 / macOS & Linux ARM64 0.1.27 / iOS 0.1.17 / 鸿蒙 0.1.21）：支持重启未登录前远程解锁、修复 Win10/D 盘安装与双显卡 503",
    tag: "windows-0.2.281",
    date: "2026-12-08",
    changes: [
      "新增 Windows 开机/重启未解锁前远程串流与外网直连支持：服务在登录界面自动拉起 SYSTEM 级串流引擎、安全桌面输入 broker 与预登录外网直连守护（--prelogin-bridge），支持在开机登录界面远程输入密码解锁，解锁后无缝交接回用户态。",
      "修复 Windows 自定义目录（如 D 盘）安装报错 0x80070642（#22 / #8 / #16）及关闭系统防火墙时报错 0x80070643；修复双显卡多显示器扩展屏 503 竞态（#19）。",
      "全端 P2P 隧道过滤代理 Fake-IP（198.18.0.0/15）并新增物理网卡直连绑定；修复 Windows 实体屏串流结束窗口尺寸未恢复，并为 Windows / Linux / macOS 增量更新新增一键「立即安装 / 打开安装包」按钮。",
    ],
  },
  {
    title: "Windows 0.2.271：虚拟屏自动安装与模式上限修复、扩展模式免卡死恢复与串流断开修复",
    tag: "windows-0.2.271",
    date: "2026-12-06",
    changes: [
      "修复多 MttVDD 实例及 WinGet 便携驱动包（VirtualDrivers.Virtual-Display-Driver）点击一键安装未写入 MttVDD.inf 的问题，并收紧 vdd_settings.xml 模式数上限至 80 以解决 0xC00000BB 无法接入虚拟屏。",
      "扩展模式交由 Windows 原生布局恢复，并自动清理过期/Fault 事务锁，避免阻塞后续连接；修复串流进行中「断开当前串流」返回 409 Conflict 的问题。",
      "修复 MSIX LocalSystem 服务（piulink-stream-service）跨会话拉起用户子进程时的桌面上下文脱离问题。",
    ],
  },
  {
    title: "全平台标准瘦身版同步上线（Windows 0.2.266 / Android 0.3.374 / macOS & Linux ARM64 0.1.23 / iOS 0.1.15 / 鸿蒙 0.1.19）",
    tag: "windows-0.2.266",
    date: "2026-12-05",
    changes: [
      "Windows 整合版从 110.02 MiB 降至 82.08 MiB（Host MSI 74.50 MiB、Client MSI 7.27 MiB）：剔除随安装包内嵌的源码压缩包、通过原生 HostFXR 启动器复用 ShareTarget 单份 .NET 8 运行时（274 份重复文件归一）并优化 Rust 原生包体积。",
      "macOS Apple Silicon / Intel 分别从 109.99 / 113.05 MiB 降至 71.75 / 78.46 MiB（移除 Qt Headers/.dSYM/.a/.prl 冗余文件、单架构裁剪并重签 Avalonia/SkiaSharp 动态库、开启目录传输工具发布剥离）。",
      "Android ARM64 / 通用版降至 7.94 / 22.79 MiB，鸿蒙 HAP 降至 31.57 MiB，iOS IPA 降至 5.81 MiB，Linux ARM64 DEB / TAR.GZ 降至 30.81 / 41.26 MiB。",
    ],
  },
  {
    title: "全端同步更新（Windows 0.2.264 / Android 0.3.373 / macOS & Linux ARM64 0.1.22 / iOS 0.1.14 / 鸿蒙 0.1.18）：移除 PIN 配对、统一连接密码与低延迟高刷优化",
    tag: "windows-0.2.264",
    date: "2026-12-05",
    changes: [
      "全端彻底移除四位 PIN 码配对逻辑，并修复 macOS 与鸿蒙控制端在设备密钥或证书变化后出现的身份校验拒绝问题（ProofRejected 支持安全身份重绑）。",
      "macOS 移除系统开机密码与 Touch ID 弹窗校验（无系统登录密码亦可正常使用），并统一连接密码与授权密码为单一「连接密码」，本机始终可切换查看与复制，重设不再要求输入旧密码。",
      "全链路串流新增远端光标自动隐藏、双端分辨率统一与局域网高刷低延迟（最高 240 Hz）及浮层闪烁修复。",
    ],
  },
  {
    title: "Windows 0.2.252 与 Android 0.3.367：雾面玻璃景深升级、安卓首页重构与社区入口",
    tag: "windows-0.2.252",
    date: "2026-12-04",
    changes: [
      "三端设置与弹窗全面提升背景高斯模糊与磨砂玻璃层次：Android 与 Windows 控制端弹窗开启时对底层页面退景模糊，Android 12+ 原生弹窗启用系统级背景模糊，Windows 被控端为子弹窗自动施加主窗口高斯模糊。",
      "重塑 Android 首页排版：统一顶部与内容区对齐轴线，主机卡采用左对齐层次与去端口地址胶囊，新增「应用列表」快捷按钮与磨砂内嵌「其他设备」卡片。",
      "三端左上角 [∞] PiuLink 图标均升级为可点击「关于 PiuLink · 开源与交流」入口，首页底栏与设置页内置 GitHub 开源仓库、QQ BUG 反馈群及 @ATIPIU 社媒入口。",
      "修复 Windows 控制端安装到只读 Program Files 后的 WebView2 缓存目录权限崩溃（0x80070005），以及 MSI 升级目录权限自定义操作顺序问题（1603/1722）。",
    ],
  },
  {
    title: "Windows 整合端深空灰 Bento 界面、双区连接主页与 120Hz 弹簧动效重构",
    tag: "windows-0.2.245",
    date: "2026-12-04",
    changes: [
      "统一控制端、被控端、串流浮层与托盘面板为中性深空灰磨砂设计，重写纯 Rust 32 位 SDF 抗锯齿渲染并搭载 120Hz 物理弹簧动效。",
      "全新「连接」双区 Bento 首页同时呈现本机被控状态（一键复制连接码、原位毛玻璃扫码卡）与远端电脑入口；画质设置页全面升级为一体式滑轨胶囊与控制中心发光磁贴。",
    ],
  },
  {
    title: "Android 客户端深空灰 Bento 控制中心与毛玻璃弹簧弹窗重构",
    tag: "android-0.3.363",
    date: "2026-12-04",
    changes: [
      "全面升级为中性深空灰磨砂配色与 Bento 控制中心布局，引入 120Hz 物理弹簧引擎与弹窗实时背景高斯毛玻璃模糊。",
      "以一体式弹簧滑轨胶囊与发光开关磁贴替代传统下拉弹窗，优化平板横屏内嵌屏幕预览、按钮比例与分栏导航体验。",
    ],
  },
  {
    title: "Windows 被控端界面焕新与串流会话增强",
    tag: "windows-0.2.243",
    date: "2026-12-03",
    changes: [
      "重构 Host 主界面为五栏高内聚布局，新增首页实时会话控制横幅、内嵌动态二维码、多显示器与超级屏幕可视化拓扑画布，以及暗色托盘快捷控制面板。",
      "新增可交互已配对与授信设备管理列表（支持单台或批量移除授权），并加固 Rust Host 双向 TLS 握手与客户端引擎线程安全。",
    ],
  },
  {
    title: "Android 触控板双指缩放、超级屏幕记忆与连接体验升级",
    tag: "android-0.3.361",
    date: "2026-12-03",
    changes: [
      "为触控板与直触模式补齐顺滑双指捏合缩放，持久化保存超级屏幕偏好以及虚拟屏与物理屏分辨率、帧率设置。",
      "焕新进串流悬浮连接卡片与显示器选择弹窗，修复 Android 16 横屏输入法兼容、多指触控偏移及应用内返回串流等细节问题。",
    ],
  },
  {
    title: "Windows P2P 双栈打洞与 STUN 超时修复",
    tag: "windows-0.2.242",
    date: "2026-12-03",
    changes: [
      "为物理网卡恢复 IPv4 + IPv6 双栈 ICE 协商（共用凭据、无虚拟网卡与废弃 IPv6 污染），解决手机对称 NAT 场景下仅 IPv4 无法直连的问题。",
      "将 STUN 探测重试窗口放宽至 350–900ms 并在超时错误中报告按地址族与候选类型汇总（不含 IP 或凭据）。",
    ],
  },
  {
    title: "Android VPN 绕过双栈直连与握手稳定性修复",
    tag: "android-0.3.360",
    date: "2026-12-03",
    changes: [
      "为绕过 VPN 的绑定网络通道补充 IPv6 绑定直连能力，并结合 STUN 超时放宽提升跨网与 4G/5G 环境首次 P2P 成功率。",
      "延续纯 Rust 原生库全量 JNI 导出与无外部代理穿透路径。",
    ],
  },
  {
    title: "Windows P2P 直连稳定性修复",
    tag: "windows-0.2.241",
    date: "2026-12-03",
    changes: [
      "修复存在系统代理 / TUN 虚拟网卡或收到 UDP ICMP 不可达响应时，ICE 接收循环退出与 STUN 获取代理出口 IP 导致的直连超时。",
      "Host 安装程序新增 piulink-direct.exe UDP 防火墙放行规则，并过滤 Tailscale、Clash/Meta 等虚拟网卡候选。",
    ],
  },
  {
    title: "Android VPN 绕过与纯 Rust 核心直连修复",
    tag: "android-0.3.359",
    date: "2026-12-03",
    changes: [
      "修复开启手机 VPN 时物理网卡直接发起 RFC 5389 STUN 探测失效并回落高延迟代理的问题，缩短 ICE 检测等待。",
      "修复 android_setsocknetwork 错误码判定，并在纯 Rust 原生库中完整导出 NativeTunnel JNI 接口。",
    ],
  },
  {
    title: "Windows 纯 Rust 引擎与原生控制端统一",
    tag: "windows-0.2.240",
    date: "2026-12-03",
    changes: ["Windows 整合版切换至单轨纯 Rust 串流引擎与原生 Rust 控制端，移除旧版运行组件，体积缩减至 114 MiB。", "直连隧道、增量更新与浏览器辅助服务全部迁移为纯 Rust 实现，支持目录树直传。"],
  },
  {
    title: "Android 纯 Rust 直连隧道与增量更新",
    tag: "android-0.3.358",
    date: "2026-12-03",
    changes: ["直连隧道与增量更新引擎迁移至纯 Rust，移除 Go 运行时依赖并显著精简 APK 体积。", "统一提取跨平台核心身份与连接逻辑至 Rust 原生库。"],
  },
  {
    title: "Android 后台保活与界面更新",
    tag: "android-0.3.357",
    date: "2026-12-02",
    changes: ["切换应用期间定期确认原 P2P 隧道仍可用，返回时更新在线状态。新增小米系统省电设置提示。", "改进手动添加电脑、系统分享、日志界面和入门指南，公告随应用语言显示。"],
  },
  {
    title: "Android 后台直连和串流诊断更新",
    tag: "android-0.3.353",
    date: "2026-12-02",
    changes: ["网络切换后跟踪后台 P2P 重连，并按实际使用的网络计量非 Wi-Fi 空闲流量。", "上传连接日志时保留视频格式、色彩模式、画面输出和解码恢复状态，便于排查闪动和卡顿。"],
  },
  {
    title: "Windows 高帧率桌面串流改进",
    tag: "windows-0.2.235",
    date: "2026-12-02",
    changes: ["NVIDIA 被控端按需发送关键帧。桌面静止时减少重复帧，恢复变化时读取最新画面。", "主机发送队列满后立即请求恢复帧，缩短画面停顿。", "修正 SDR 桌面的 sRGB 色彩标记，使接收端能按正确的亮度曲线显示画面。"],
  },
  {
    title: "Windows 高帧率细字闪糊修复",
    tag: "windows-0.2.234",
    date: "2026-12-02",
    changes: ["为 NVIDIA 编码的关键帧留出短时码率空间，合并紧邻的恢复请求，改善高帧率串流的文字稳定性。"],
  },
  {
    title: "Android HDR 编解码器协商修复",
    tag: "android-0.3.351",
    date: "2026-12-02",
    changes: ["HDR 串流优先使用两端共同支持的 10 位格式。诊断显示实际解码色彩模式。"],
  },
  {
    title: "Windows 高光层次和共享画面采集修复",
    tag: "windows-0.2.233",
    date: "2026-12-02",
    changes: ["HDR 桌面串流为 SDR 时保留 FP16 采集。共享采集会跳过重复纹理，在编码截止前重试获取新画面。"],
  },
  {
    title: "安卓回到前台时保留正在使用的 P2P 通道",
    tag: "android-0.3.350",
    date: "2026-12-02",
    changes: ["修复后台重连和前台串流之间的竞态。Android 恢复前台后，排队的后台任务会重新检查连接状态。"],
  },
  {
    title: "Windows 本地光标与独占显示恢复改进",
    tag: "windows-0.2.232",
    date: "2026-12-02",
    changes: ["新版 Host 支持客户端协商本地光标。独占单块物理屏且显示模式未变时，会跳过多余的模式枚举。"],
  },
  {
    title: "安卓 P2P 支持后台保活和换网恢复",
    tag: "android-0.3.349",
    date: "2026-12-02",
    changes: ["已验证的 P2P 通道可在应用退到后台后保持。换网后会尝试恢复，非 Wi-Fi 时控制后台保活和重连流量。"],
  },
  {
    title: "安卓可通过 P2P 向电脑传文件",
    tag: "android-0.3.346",
    date: "2026-12-01",
    changes: ["在安卓系统分享菜单选择 PiuLink，即可把文件发给配对的电脑。Windows 会自动识别已信任设备，首次发送也无需再次确认。Windows 0.2.228 整合包缩小至 129.61 MiB，Linux 独立被控端已更新至 0.1.12。"],
  },
  {
    title: "Windows 设置入口重新整理",
    tag: "windows-0.2.227",
    date: "2026-12-01",
    changes: ["常用设置可以选择远程屏幕、编辑按键映射和开关共享文本剪贴板。外观与语言移到侧栏底部，高级设置会记住上次打开的分类。"],
  },
  {
    title: "Windows 被控端切换到 Rust 串流引擎",
    tag: "windows-0.2.226",
    date: "2026-12-01",
    changes: ["Windows 0.2.226 套件包含被控端和控制端。安卓 0.3.343 支持使用已有配对卡连接，断开后可从同一张卡再次进入桌面。"],
  },
  {
    title: "iOS 和鸿蒙可直接编辑视频尺寸",
    tag: "ios-0.1.12",
    date: "2026-12-01",
    changes: [
      "iOS / iPadOS 0.1.12 可点按当前视频尺寸编辑宽高，取消会保留原选择。",
      "鸿蒙 0.1.16 可分别设置全局和外网视频尺寸，自定义尺寸确认后立即选中，下次连接时使用。",
    ],
  },
  {
    title: "安卓串流中可切换电脑桌面分辨率",
    tag: "windows-0.2.206",
    date: "2026-12-01",
    changes: [
      "将 Windows 更新至 0.2.206、安卓更新至 0.3.341，在串流中的「屏幕 → 画面」选择电脑桌面分辨率，可同步调整当前显示器和视频画面。",
      "也可单独降低视频分辨率以节省带宽。电脑桌面选项由当前显示器在现有刷新率下支持的模式决定。",
    ],
  },
  {
    title: "Windows 首页优先连接，新增本机诊断",
    tag: "windows-0.2.205",
    date: "2026-12-01",
    changes: [
      "首页可直接输入邀请链接或 IP 地址，或从最近三台设备重连。邀请二维码和复制链接仍在首页。",
      "设置按远程设备、本机和应用分组。可在「本机服务与诊断」查看连接失败的原因和处理办法。",
    ],
  },
  {
    title: "Android 公告适配窄屏和宽屏",
    tag: "android-0.3.340",
    date: "2026-12-01",
    changes: [
      "首页使用紧凑的公告横条，支持窄屏文字换行，并与平板横竖屏的设备区对齐。",
    ],
  },
  {
    title: "Android 首页公告可以关闭",
    tag: "android-0.3.339",
    date: "2026-12-01",
    changes: [
      "点公告右上角的 × 可收起当前公告。重新打开应用时会记住关闭状态，新公告仍会显示。",
    ],
  },
  {
    title: "Android 启动时预检历史连接",
    tag: "android-0.3.338",
    date: "2026-12-01",
    changes: [
      "打开应用或切换网络时，并行预检已配对电脑的连接路径。可在设置里关闭。",
      "电脑正在串流时，可以选择结束旧会话并连接。文件接收服务会重试暂时被占用的端口。",
    ],
  },
  {
    title: "Windows 安装程序可切回默认目录",
    tag: "windows-0.2.204",
    date: "2026-12-01",
    changes: [
      "首次安装选择了权限不合适的目录时，可以直接改用默认程序目录。升级会保留安全的原安装位置。",
    ],
  },
  {
    title: "Android 显示公网连接进度并修复 Win 键",
    tag: "android-0.3.336",
    date: "2026-12-01",
    changes: [
      "页面提示当前连接阶段和已等待时间，可以取消。显示桌面首帧后提示自动收起。",
      "内置电脑键盘轻点 Win 可打开开始菜单，长按后可与其他键组合。",
    ],
  },
  {
    title: "Android 连接提醒移到系统通知栏",
    tag: "android-0.3.335",
    date: "2026-12-01",
    changes: [
      "连接进度和信任设备提示可以在系统通知栏查看。支持取消连接、关闭单项提醒和在设置里恢复。",
      "优先检查电脑当前的地址，旧地址不可达时更快返回连接方式选择。",
    ],
  },
  {
    title: "整合版支持更新较早的 Windows 预览版",
    tag: "windows-0.2.203",
    date: "2026-12-01",
    changes: [
      "被控端安装版本提升至 0.2.203。原来使用独立预览版的电脑可安装此整合包更新。",
    ],
  },
  {
    title: "恢复扫码配对和公网直连",
    tag: "windows-0.2.202",
    date: "2026-12-01",
    changes: [
      "Windows 整合版恢复被控端的扫码配对和公网直连设置，修复部分手机和平板连接时提示没有可用屏幕的问题。",
      "可从旧版直接升级，已有配对和设置会保留。",
    ],
  },
  {
    title: "查看连接进度和失败原因",
    tag: "windows-0.2.201",
    date: "2026-12-01",
    changes: [
      "Windows 和 Android 会显示邀请直连和主机授权进度。Android 串流中可以查看连接方式，并从失败提示打开诊断。",
      "macOS 和 Linux 控制端改进了设备管理和连接设置。Linux 被控端增加邀请信令服务设置。",
    ],
  },
  {
    title: "串流键盘支持多条按键映射",
    tag: "windows-0.2.200",
    date: "2026-11-30",
    changes: [
      "Windows、Android、macOS、Linux、iOS 和鸿蒙客户端新增映射列表，可以搜索键位，逐条新增、编辑和删除。",
      "配置保存在当前客户端，重新连接串流后生效。",
    ],
  },
  {
    title: "检查更新优先使用官网",
    tag: "windows-0.2.199",
    date: "2026-11-30",
    changes: [
      "客户端从 PiuLink 官网获取版本清单和下载链接。安装包和增量索引由外部 CDN 提供，GitHub 作为备用。",
      "Windows Host 修复同一捕获目标重复请求时的租约重写，并限制扩展屏会话捕获的启用条件。",
      "已安装旧版且无法访问 GitHub 时，可用本页的 CDN 链接下载新版。",
    ],
  },
  {
    title: "上传日志时可描述问题",
    tag: "windows-0.2.198",
    date: "2026-11-30",
    changes: [
      "Windows、Android、macOS、Linux 控制端和 iOS 可随诊断摘要附上问题描述。",
      "填写时可参考设备与功能、操作步骤和遇到的现象。描述可选，最多 500 字。",
    ],
  },
  {
    title: "公网邀请连接失败诊断",
    tag: "windows-0.2.196",
    date: "2026-11-30",
    changes: [
      "Windows 和 Android 的邀请失败弹窗会区分公网入口关闭与 P2P 打洞未成功。",
      "新版 Windows Host 会保存公网入口设置，并在重启后恢复。",
    ],
  },
  {
    title: "各平台串流更新与远程演示",
    tag: "windows-0.2.195",
    date: "2026-11-30",
    changes: [
      "普通串流可在两端同时播放主机声音。主机审批未响应时，可输入连接密码继续。",
      "Windows Host 可发起网页演示。访客默认仅观看，可以通话、聊天和申请控制权。",
    ],
  },
  {
    title: "Windows 整合版 0.2.194",
    tag: "windows-0.2.194",
    date: "2026-11-30",
    changes: ["控制端首页和被控端概览新增动态官网公告。"],
  },
  {
    title: "Android 0.3.309",
    tag: "android-0.3.309",
    date: "2026-11-30",
    changes: ["首页可查看并展开官网公告。", "网络恢复后，已保存的 P2P 邀请可自动重建通道和恢复串流。"],
  },
  {
    title: "Windows 整合版 0.2.193",
    tag: "windows-0.2.193",
    date: "2026-11-30",
    changes: ["主机信息传输中断时提示重新连接，离线电脑在首页直接显示检查步骤。", "修正主机授权不可达时误走旧版配对码，以及中文配对提示识别。"],
  },
  {
    title: "Windows 整合版 0.2.192",
    tag: "windows-0.2.192",
    date: "2026-11-30",
    changes: ["Windows Hello 可用时，通过 PIN 或生物识别授权信任。", "电脑不支持当前验证接口或未配置 Hello 时，主人可在本机核对设备后点击确认。"],
  },
  {
    title: "Android 0.3.304",
    tag: "android-0.3.304",
    date: "2026-11-30",
    changes: ["首页设备名和连接状态跟随所选主题，深色模式下刷新列表也能看清。", "内置电脑键盘加宽 Shift、回车、退格和空格，方向键按倒 T 形排列。"],
  },
  {
    title: "Windows 整合版 0.2.191",
    tag: "windows-0.2.191",
    date: "2026-11-29",
    changes: ["在「帮助与更新」加入七章节离线新手指南，首页可直接打开。", "对方地址框旁说明同网使用本机 IP、异地使用邀请链接。"],
  },
  {
    title: "Android 0.3.302",
    tag: "android-0.3.302",
    date: "2026-11-29",
    changes: ["在「设置 → 帮助」加入离线新手指南，涵盖扫码、IP 直连、主机审批和撤销信任。", "设备列表为空时会说明下一步，连接错误弹窗的帮助可跳到故障排查。"],
  },
  {
    title: "Windows 整合版 0.2.190",
    tag: "windows-0.2.190",
    date: "2026-11-29",
    changes: ["帮助与更新页可查看当前安装版本，再检查或下载安装包。", "侧栏按内容取宽，主机设置在窄窗口中自动改为上下排列。"],
  },
  {
    title: "Android 0.3.301",
    tag: "android-0.3.301",
    date: "2026-11-29",
    changes: ["进入设置，右上角即可检查更新。更新页跟随应用主题。", "设备名称与 P2P 邀请分行，隐私屏和应用库会根据可用空间排列。", "扫码留空密码会向主机请求本次授权。"],
  },
  {
    title: "Windows 整合版 0.2.188",
    tag: "windows-0.2.188",
    date: "2026-11-29",
    changes: ["首页保留两个连接入口，拉开本机信息、邀请和设置项的间距。", "Windows 主机使用基于 Sunshine 的串流引擎，安装包自带 x64 VC++ 运行库，修复部分电脑缺少 DLL 时无法接收连接的问题。"],
  },
  {
    title: "Android 0.3.296",
    tag: "android-0.3.296",
    date: "2026-11-29",
    changes: ["手机和平板首页两侧留出更多空间，设置分组和选项之间的间距增加。"],
  },
  {
    title: "Windows 整合版 0.2.183",
    tag: "windows-0.2.183",
    date: "2026-11-29",
    changes: ["首页地址框和连接按钮等高。设置页中的输入框、操作按钮和密码提示已对齐。"],
  },
  {
    title: "Android 0.3.295",
    tag: "android-0.3.295",
    date: "2026-11-29",
    changes: ["首页的桌面、隐私屏和应用库入口已对齐。设置项的导航箭头和帮助按钮固定在行尾。"],
  },
  {
    title: "macOS 控制端 0.1.14",
    tag: "macos-0.1.14",
    date: "2026-11-29",
    changes: ["Apple Silicon 和 Intel 应用包均内置 PiuLink 串流接收器与直连工具。"],
  },
  {
    title: "iPhone / iPad 控制端 0.1.6",
    tag: "ios-0.1.6",
    date: "2026-11-29",
    changes: ["首次使用 IP 可核对目标主机标识并请求授权。VoiceOver 可读出桌面和应用卡片名称。"],
  },
  {
    title: "Windows 整合版 0.2.182",
    tag: "windows-0.2.182",
    date: "2026-11-29",
    changes: ["连接由主机主人审批。仅允许本次在断开后失效，长期信任需要 Windows Hello 身份验证。控制端会提示审批超时后重新连接。已用 Android 平板实测：仅本次放行、Windows Hello 信任、取消信任后重新审批，均已进入 Windows 桌面。"],
  },
  {
    title: "鸿蒙原生控制端 0.1.11",
    tag: "harmony-0.1.11",
    date: "2026-11-29",
    changes: ["在 API 24 模拟器上完成新包安装和局域网主机发现。首次用 IP 连接可先核对主机标识。"],
  },
  {
    title: "Android 0.3.293",
    tag: "android-0.3.293",
    date: "2026-11-29",
    changes: ["局域网可请求主机授权，审批超时会提示重新连接。底部快捷键支持单排和双排，虚拟键盘布局可在设置中调整。"],
  },
  {
    title: "Windows 整合版 0.2.145",
    tag: "windows-0.2.145",
    date: "2026-11-28",
    changes: [
      "远程唤醒提示和本机引擎控制跟随所选显示语言切换。",
      "修复上次会话已结束后，重新串流仍反复等待恢复显示布局的问题。",
      "Windows 统一提供整合版。首次安装小包为 92.65 MB，包含控制端和被控端。",
    ],
  },
  {
    title: "Windows 整合版 0.2.144",
    tag: "windows-0.2.144",
    date: "2026-11-28",
    changes: [
      "主机串流进程和服务程序已采用 PiuLink 文件名。整合版包含 Host 0.2.144 和 Client 0.2.41。",
      "显卡诊断工具改用 Rust 调用 Windows DXGI，从 19.62 MiB 缩至 209 KiB，保留原有显卡与显示器信息。",
      "首次安装小包为 95.17 MB，包含完整离线组件。已有公开整合版可以在应用内更新。",
    ],
  },
  {
    title: "Windows 整合版 0.2.142",
    tag: "windows-0.2.142",
    date: "2026-11-28",
    changes: [
      "首次安装默认下载离线小包，在本机还原出相同的完整安装程序。已有版本可以继续使用应用内增量更新。",
      "Windows x64 整合版包含 Host 0.2.140 和 Client 0.2.41。主机管理页、引擎图标与托盘使用 PiuLink 标识。",
      "已安装公开整合版 0.2.141 的用户可在应用内检查更新。使用四段版本号的旧开发版请从官网下载整合包。",
    ],
  },
  {
    title: "Android 0.3.264 · 串流底部快捷键栏",
    tag: "android-0.3.264",
    date: "2026-11-28",
    changes: [
      "在串流画面底部轻点即可复制、粘贴、切换窗口或发送 Esc。打开软键盘后也能使用快捷键。",
      "快捷键栏可设为自动、始终显示或关闭。自动模式会在连接实体键盘时隐藏，断开后恢复。",
      "通用版与 ARM64 精简版均可在应用设置中检查更新。",
    ],
  },
  {
  "title": "PiuLink Rust · 全新主线",
  "tag": "rust-2026.11.28",
  "date": "2026-11-28",
  "changes": [
    "Windows Host 与控制端采用 Rust 串流代码。桌面控制端与 Android 共用视频整帧重组及音视频丢包恢复逻辑。",
    "Ubuntu 26.04 x64 整合 DEB 内置 Rust 接收引擎，可从应用菜单直接开始串流。",
    "PiuLink Rust 是完全全新的开发版本。自本次发布起，后续优化、修复和功能迭代统一基于新的 main。旧版 fork、旧版 commit 和基于旧主线的 PR 均不接受合并。希望继续贡献的开发者，请从新的 main 创建新的 fork 或分支，重新实现所需改动并提交新的 PR。",
    "鸿蒙提供 API 24 模拟器开发包；iOS 提供已接入 Rust 的源码，本次未发布 iOS IPA 或 macOS 安装包。"
  ]
},
  {
    title: "Linux 整合版 0.1.0",
    tag: "linux-suite-0.1.0",
    date: "2026-11-27",
    changes: [
      "Ubuntu 26.04 x64 可以只安装一个 DEB，同时获得控制端和被控端。首次打开组件设置时会校验下载的 Moonlight 和 Sunshine。",
      "整合版有独立的增量更新通道。升级时会显示实际下载量，已安装的单独版可通过 apt 切换到整合版。",
    ],
  },
  {
    title: "鸿蒙、Linux 和 macOS 增量更新",
    tag: "unix-harmony-updates-2026.11.27",
    date: "2026-11-27",
    changes: [
      "鸿蒙 0.1.5 可在「设置 → 关于 → 检查更新」下载并保存 HAP。手机模拟器从 0.1.4 升级时下载 6.60 MiB，复用 28.34 MiB。0.1.2 及更早版本需先手动安装一次。",
      "Linux 控制端 0.1.12 的 x64 和 ARM64 DEB 从 0.1.11 升级时分别下载 10.17 和 9.06 MiB。WSL2 被控端从 0.1.8 升至 0.1.9，下载 92,282 字节。",
      "macOS 控制端 0.1.12 的 Apple 芯片、Intel 和通用安装包都通过了 GitHub 分段下载与完整文件校验。macOS 和 iOS 未做苹果真机验证。",
    ],
  },
  {
    title: "iOS 0.1.4 和鸿蒙原生 0.1.2",
    tag: "mobile-preview-2026.11.27",
    date: "2026-11-27",
    changes: [
      "iOS 保留应用内更新，修复了带封面的应用卡片名称；鸿蒙调整了 x86 手机模拟器的 4K 自动码率上限。",
      "两个客户端均已在手机模拟器上完成桌面串流、音频输出和键鼠输入验证。下载页提供未签名 IPA 与 HAP。",
    ],
  },
  {
    title: "Windows 整合版 0.2.140 · 升级后自动恢复 Host",
    tag: "windows-0.2.140",
    date: "2026-11-27",
    changes: [
      "Windows 默认下载升级为 0.2.140 整合版，内含被控端 0.2.138、控制端 0.2.39。安装器会在升级后恢复之前运行的 Host。",
      "在已安装的 0.2.139 中点击「检查更新」，实际下载安装包内容 20.26 MiB，复用旧包 99.39 MiB，完整包 119.65 MiB。",
      "实机升级保留 14 个配对。Host 自动恢复到托盘后，安卓平板首次点击原电脑卡片即进入桌面，3.535 秒出首帧。连续三次连接均无需重新配对。",
    ],
  },
  {
    title: "Windows 0.2.139 · 应用内升级实测",
    tag: "windows-0.2.139",
    date: "2026-11-27",
    changes: [
      "从 0.2.138 点击「检查更新」，有可复用旧包时从 GitHub 下载 19.93 MiB，复用 99.62 MiB。旧包不在该版本可识别的位置时，实测下载完整的 119.54 MiB。",
      "0.2.139 开始会自动查找 Windows 记录的原安装包位置。本次升级保留了 14 个配对。安装器关闭 Host 后未自动重启，平板首次回连失败。在开始菜单重新打开 PiuLink Host 后，从原电脑卡片连续三次进入桌面，均无需重新配对。",
      "0.2.139 发布时供软件内升级验证，当时的官网默认下载为 0.2.138。",
    ],
  },
  {
    title: "Windows 默认下载升级至 0.2.138",
    tag: "desktop-updates-2026.11.27",
    date: "2026-11-27",
    changes: [
      "Windows x64 默认下载现为 0.2.138 整合版，包含被控端 0.2.136 和控制端 0.2.37，可在软件内检查更新。从 0.2.136 覆盖升级已在实机验证，配置和 14 个已有配对全部保留。",
      "安卓平板使用原配对连续三次打开桌面，点击后均在 1.05 秒内出画面。每次断开后，主机均恢复原双屏布局。",
      "Windows 整合预览版 0.2.138 把运行库与应用分开压缩，Linux 客户端 0.1.11 和被控端 0.1.8 的 DEB 按文件分块。旧布局首次升级可能接近完整下载。",
      "以两个真实版本的内容采用新布局进行本地对照：Windows 下载 38.25 / 119.45 MiB，Linux x64 DEB 下载 13.44 / 35.06 MiB。Mac 和 Linux 客户端也可以选择其他文件夹中的旧安装包。",
    ],
  },
  {
    title: "跨平台增量更新预览",
    tag: "updates-preview-2026.11.27",
    date: "2026-11-27",
    changes: [
      "Windows 整合版 0.2.137、macOS / Linux 控制端 0.1.10、Linux 被控端 0.1.7 和 iOS 0.1.3 加入检查更新。更新文件来自 GitHub，复用旧包中相同的内容并验证完整文件。",
      "macOS 和 iOS 未做真机验证，iOS 更新后仍需自行签名。",
    ],
  },
  {
    title: "Android 0.3.225",
    tag: "android-0.3.225",
    date: "2026-11-27",
    changes: [
      "在「设置 → 高级选项 → 检查更新」复用当前 APK 下载新版本，由系统确认安装。旧版需从 GitHub 覆盖安装一次。平板从 0.3.224 升至 0.3.225 时，55.43 MiB 的通用包实际下载 2.50 MiB。",
      "在「设置 → 界面外观」选择哪些提醒可以弹出，或恢复以前勾选了「下次不再提醒」的提示。",
    ],
  },
  {
    title: "Windows 整合版 0.2.136",
    tag: "windows-0.2.136",
    date: "2026-11-27",
    changes: [
      "Windows 默认下载的离线整合版从 180.42 MiB 减至 118.47 MiB。内含 Host 0.2.135 和 Client 0.2.36，两端共用的运行库只下载一次。",
      "已在 Windows x64 实测从 0.2.135 升级、从系统维护入口修复，以及卸载后重装。14 个已有配对、Host 配置、客户端连接历史和证书均保留。",
    ],
  },
  {
    title: "Android 0.3.222",
    tag: "android-0.3.222",
    date: "2026-11-27",
    changes: [
      "电脑列表会同时检查当前地址、上次连接线路和历史记录里属于当前局域网的地址。换网后，一个失效地址不会挡住已经响应的电脑。",
      "已配对电脑在刷新期间可以直接点「桌面」。连接前仍会校验主机身份，局域网广播发现新电脑后会立即尝试连接。",
    ],
  },
  {
    title: "Windows 整合版 0.2.135",
    tag: "windows-0.2.135",
    date: "2026-11-27",
    changes: [
      "Windows 默认下载整合版，一次安装控制端 0.2.36 和被控端 0.2.135。只需要一个角色时，可在 Windows 下载列表选择单独的 MSI。",
      "被控端离线安装包从上一公开版的 148.9 MiB 减至 95.1 MiB，保留串流引擎、P2P、网页访问和 Windows 分享。超级屏断开后可恢复实体屏布局。",
    ],
  },
  {
    title: "Android 0.3.209",
    tag: "android-0.3.209",
    date: "2026-11-26",
    changes: [
      "丢帧时默认保留最后一张完整画面，恢复期间保持编码码率。持续弱网时可能短暂停画。",
      "使用 Clash 时，可在「设置 → 画面与网络」开启「P2P 串流优先直连」。VPN 允许绕行时，原邀请可以通过 Wi-Fi 或移动数据串流，性能面板会显示实际选路。",
      "串流内的「屏幕设置」把分辨率和帧率放在「画面」，把切屏和开关放在「显示器」。电脑卡片可以直接打开已保存的邀请，或进入「超级屏」。",
    ],
  },
  {
    title: "Windows Host 0.2.131",
    tag: "host-0.2.131",
    date: "2026-11-26",
    changes: [
      "Android 0.3.206 连接这台电脑后，可在串流菜单打开「屏幕」，直接调整串流帧率和分辨率。画面在当前会话中切换，无需断开重连。",
      "已用安卓平板实测普通桌面和「超级屏」在 4K 与 1080p 之间往返切换，帧率可在 30 与 60 FPS 之间切换。GameViewer 虚拟显示器占用桌面时会阻止「超级屏」启动。",
    ],
  },
  {
    title: "Android 0.3.206",
    tag: "android-0.3.206",
    date: "2026-11-26",
    changes: [
      "同一台电脑的内网 IP、外网 IP 和邀请链接保存在一起。切换网络后，点电脑即可自动选路，连接失败时可以手动选。",
      "开启 VPN 时，如果同一 Wi-Fi 上的电脑可直连，客户端会优先走局域网。经 VPN 串流时，自动码率会根据持续升高的往返延迟提前下调。",
      "连接支持实时调整的 Host 后，可在串流菜单的「屏幕」面板切换帧率和分辨率，无需重新连接。",
    ],
  },
  {
    title: "Android 0.3.186",
    tag: "android-0.3.186",
    date: "2026-11-25",
    changes: ["触控板新增七档鼠标速度。在串流菜单里调节后立即生效，下次连接也会记住。"],
  },
];

function ReleaseNote({ entry }) {
  return (
    <details className="release-entry">
      <summary>
        <time dateTime={entry.date}>{entry.date.replaceAll("-", ".")}</time>
        <span>{entry.title}</span>
        <i aria-hidden="true" />
      </summary>
      <div className="release-body">
        <ul>{entry.changes.map((change) => <li key={change}>{change}</li>)}</ul>
        <a href={repository + "/releases/tag/" + entry.tag}>在 GitHub 查看此版本 <Icon name="external" size={13} /></a>
      </div>
    </details>
  );
}

function Changelog() {
  return (
    <section id="changelog" className="wrap changelog" aria-labelledby="changelog-title">
      <div className="changelog-heading">
        <h2 id="changelog-title">更新记录</h2>
        <a href={repository + "/releases"}>GitHub Releases <Icon name="external" size={14} /></a>
      </div>
      <div className="changelog-list">
        {updates.slice(0, 3).map((entry) => <ReleaseNote key={entry.tag} entry={entry} />)}
        <details className="older-notes">
          <summary>更早的版本（{updates.length - 3}）</summary>
          {updates.slice(3).map((entry) => <ReleaseNote key={entry.tag} entry={entry} />)}
        </details>
      </div>
    </section>
  );
}

const communityGroups = [
  ["算法前沿讨论", "algorithm"],
  ["AI 科技生产力工具", "productivity"],
  ["AI 娱乐工具", "entertainment"],
];

function Community() {
  return (
    <section id="community" className="wrap community" aria-labelledby="community-title">
      <div className="community-heading">
        <div><h2 id="community-title">一起交流</h2><p>加入 ATIPIU 的 QQ 社群，聊算法、工具与创作，也可以在群里反馈 PiuLink 的使用问题和 BUG。</p></div>
        <a href="https://blog.atipiu.org/community/">查看博客社群页面 <Icon name="external" size={14} /></a>
      </div>
      <div className="community-grid">
        {communityGroups.map(([name, slug]) => (
          <div className="community-topic" key={slug}>
            <h3>{name}</h3>
            <div className="community-codes">
              {[1, 2].map(number => {
                const url = `https://blog.atipiu.org/assets/community/qq-${slug}-${number}.jpg`;
                return <a href={url} key={number}><img src={url} alt={`${name} QQ 群 ${number} 二维码`} loading="lazy" /><span>QQ 群 {number} · 查看原图</span></a>;
              })}
            </div>
          </div>
        ))}
      </div>
      <p className="community-note">用 QQ 扫码加入，同一主题的 1、2 群任选其一；手机可打开原图后保存识别。入群情况以 QQ 提示为准。</p>
    </section>
  );
}

function AboutProduct() {
  return <section className="wrap product-about" aria-labelledby="about-title">
    <h2 id="about-title">关于 PiuLink</h2>
    <p>PiuLink 是兼容 Moonlight 的跨平台远程桌面与游戏串流工具。Windows 被控端使用独立的 Rust 串流引擎。用手机、平板、电视或另一台电脑连接自己的电脑，访问桌面和应用，并使用键鼠、触控或手柄。</p>
    <p>Windows 整合版包含控制端和被控端，其他平台的功能、安装和测试范围见各平台下载说明。建议先在同一局域网完成配对；异地直连取决于网络，邀请功能属于实验功能，PiuLink 不提供音视频中转。</p>
    <p><a href={base + "help/beginners.html"}>中文安装指南</a> · <a href={base + "help/beginners-en.html"}>English installation guide</a> · <a href={base + "help/about-en.html"}>About PiuLink in English</a></p>
  </section>;
}

export function Experience() {
  const [selected, setSelected] = useState(initial);
  const page = useRef(null);
  const player = useRef(null);
  useSceneMotion(page);
  useEffect(() => {
    if (["#film", "#downloads", "#changelog"].includes(location.hash)) {
      document.getElementById(location.hash.slice(1)).scrollIntoView({ behavior: "instant" });
    }
  }, []);
  function playFilm(event) {
    if (!event.ctrlKey && !event.metaKey && !event.shiftKey && !event.altKey) {
      player.current.play().catch(() => {
        player.current?.focus({ preventScroll: true });
      });
    }
  }
  function setSystem(id) {
    setSelected(id);
    const url = new URL(location.href);
    url.searchParams.set("platform", id);
    history.replaceState(null, "", url);
  }
  return (
    <MirrorProvider>
      <div ref={page} className="site">
      <a className="skip" href="#downloads">
        跳到安装包
      </a>
      <header className="masthead">
        <div className="wrap nav">
          <a href="./" aria-label="PiuLink 首页">
            <Brand />
          </a>
          <nav aria-label="主导航">
            <a className="current-link" href="#downloads">
              所有平台
            </a>
            <a href={base + "help/beginners.html"}>新手指南</a>
            <a href={repository + "/issues/new/choose"}>BUG 反馈</a>
            <a className="repo-link" href={repository}>
              <Icon name="github" size={16} />
              GitHub <Icon name="external" size={12} />
            </a>
          </nav>
        </div>
      </header>
      <main>
        <Hero selected={selected} setSystem={setSystem} playFilm={playFilm} />
        <Downloads selected={selected} setSystem={setSystem} />
        <ProductFilm player={player} />
        <AboutProduct />
        <Changelog />
        <Community />
      </main>
      <footer className="wrap footer">
        <span>© {edition.date.slice(0, 4)} ATIPiu Labs</span>
        <nav className="footer-links" aria-label="ATIPIU 社交账号与网站信息">
          <a href={repository + "/issues/new/choose"}>BUG 反馈</a>
          <a href="https://blog.atipiu.org/">博客</a>
          <a href="https://www.xiaohongshu.com/user/profile/63610722000000001f01b8ac">小红书</a>
          <a href="https://www.douyin.com/user/MS4wLjABAAAAd4xTU3Y2zf-oWyxOcxvolhVusGsPYqmAVfRIlDwt38hJ6WEefz0eEJCE34MAHEtr">抖音</a>
          <a href="https://space.bilibili.com/113593166">哔哩哔哩</a>
          <a href="https://svs.gsfc.nasa.gov/4720/">月面数据 · NASA SVS</a>
        </nav>
      </footer>
      </div>
    </MirrorProvider>
  );
}
