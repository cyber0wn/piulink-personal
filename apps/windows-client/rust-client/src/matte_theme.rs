/// PiuLink Matte Glass (雾面玻璃) design system CSS for Windows Desktop Dioxus & macOS WebKit UI.
pub const PIULINK_THEME_CSS: &str = r#"
html, body, #main {
  width: 100%;
  height: 100%;
  margin: 0;
  padding: 0;
  background: #b8c8ca;
  color: #24343a;
  font-family: Inter, "Segoe UI", "PingFang SC", "Microsoft YaHei", system-ui, sans-serif;
  -webkit-font-smoothing: antialiased;
  overflow: hidden;
  user-select: none;
}

#piulink-demo {
  color-scheme: light;
  --piu-bg: #eef2f0;
  --piu-bg-cool: #bcd1d7;
  --piu-bg-warm: #f4f1ea;
  --ink: #24343a;
  --muted: #596b72;
  --line: rgba(84, 113, 123, 0.16);
  --accent: #28535c;
  --piu-primary: #28535c;
  --piu-primary-hover: #1f424a;
  --piu-on-primary: #ffffff;
  --piu-glass: rgba(255, 255, 255, 0.56);
  --piu-glass-soft: rgba(255, 255, 255, 0.44);
  --piu-glass-hover: rgba(255, 255, 255, 0.80);
  --piu-glass-edge: rgba(255, 255, 255, 0.86);
  --piu-surface-elevated: rgba(255, 255, 255, 0.92);
  --piu-input-bg: rgba(255, 255, 255, 0.72);
  --piu-input-border: rgba(84, 113, 123, 0.22);
  --piu-error: #a4443c;
  --piu-error-bg: rgba(244, 231, 225, 0.84);
  --piu-focus: #427e8e;
  --piu-disabled-bg: #d2e1e5;
  --piu-disabled-text: #768b93;
  --piu-shadow: 0 10px 28px rgba(30, 58, 65, 0.09);
  --piu-shadow-soft: 0 6px 18px rgba(30, 58, 65, 0.05);
  --piu-window-wash: linear-gradient(135deg, rgba(255, 255, 255, 0.56) 0%, rgba(247, 250, 248, 0.48) 45%, rgba(238, 245, 244, 0.42) 100%);
  --piu-radius-panel: 24px;
  --piu-radius-tile: 18px;
  --piu-radius-control: 12px;
  --piu-radius-menu: 14px;
  --piu-blur: 24px;
  position: relative;
  isolation: isolate;
  width: 100%;
  height: 100%;
  display: flex;
  flex-direction: column;
  color: var(--ink);
  font: 13px/1.5 Inter, "Segoe UI", "PingFang SC", "Microsoft YaHei", system-ui, sans-serif;
  outline: none;
}

#piulink-demo[data-piu-theme="dark"] {
  color-scheme: dark;
  --piu-bg: #101b20;
  --piu-bg-cool: #193138;
  --piu-bg-warm: #252724;
  --ink: #eff5f5;
  --muted: #b2c0c4;
  --line: rgba(255, 255, 255, 0.12);
  --accent: #90c3cd;
  --piu-primary: #90c3cd;
  --piu-primary-hover: #a5d5df;
  --piu-on-primary: #102b32;
  --piu-glass: rgba(34, 52, 60, 0.76);
  --piu-glass-soft: rgba(28, 44, 52, 0.66);
  --piu-glass-hover: rgba(44, 67, 77, 0.88);
  --piu-glass-edge: rgba(255, 255, 255, 0.16);
  --piu-surface-elevated: rgba(26, 42, 50, 0.95);
  --piu-input-bg: rgba(16, 27, 32, 0.72);
  --piu-input-border: rgba(255, 255, 255, 0.16);
  --piu-error: #f2aaa2;
  --piu-error-bg: rgba(164, 68, 60, 0.24);
  --piu-focus: #a5d5df;
  --piu-disabled-bg: #2d434b;
  --piu-disabled-text: #8da4ab;
  --piu-shadow: 0 12px 32px rgba(0, 0, 0, 0.28);
  --piu-shadow-soft: 0 6px 18px rgba(0, 0, 0, 0.20);
  --piu-window-wash: linear-gradient(145deg, rgba(16, 27, 32, 0.56) 0%, rgba(19, 34, 41, 0.52) 52%, rgba(21, 32, 36, 0.60) 100%);
}

@media (prefers-color-scheme: dark) {
  #piulink-demo[data-piu-theme="system"] {
    color-scheme: dark;
    --piu-bg: #101b20;
    --piu-bg-cool: #193138;
    --piu-bg-warm: #252724;
    --ink: #eff5f5;
    --muted: #b2c0c4;
    --line: rgba(255, 255, 255, 0.12);
    --accent: #90c3cd;
    --piu-primary: #90c3cd;
    --piu-primary-hover: #a5d5df;
    --piu-on-primary: #102b32;
    --piu-glass: rgba(34, 52, 60, 0.76);
    --piu-glass-soft: rgba(28, 44, 52, 0.66);
    --piu-glass-hover: rgba(44, 67, 77, 0.88);
    --piu-glass-edge: rgba(255, 255, 255, 0.16);
    --piu-surface-elevated: rgba(26, 42, 50, 0.95);
    --piu-input-bg: rgba(16, 27, 32, 0.72);
    --piu-input-border: rgba(255, 255, 255, 0.16);
    --piu-error: #f2aaa2;
    --piu-error-bg: rgba(164, 68, 60, 0.24);
    --piu-focus: #a5d5df;
    --piu-disabled-bg: #2d434b;
    --piu-disabled-text: #8da4ab;
    --piu-shadow: 0 12px 32px rgba(0, 0, 0, 0.28);
    --piu-shadow-soft: 0 6px 18px rgba(0, 0, 0, 0.20);
    --piu-window-wash: linear-gradient(145deg, rgba(16, 27, 32, 0.56) 0%, rgba(19, 34, 41, 0.52) 52%, rgba(21, 32, 36, 0.60) 100%);
  }
}

#piulink-demo *, #piulink-demo *::before, #piulink-demo *::after {
  box-sizing: border-box;
}

#piulink-demo [hidden] { display: none !important; }
#piulink-demo button, #piulink-demo input, #piulink-demo select, #piulink-demo textarea { font: inherit; color: inherit; }
:where(#piulink-demo button) {
  min-height: 36px;
  border-radius: var(--piu-radius-control);
  border: 0;
  touch-action: manipulation;
  -webkit-tap-highlight-color: transparent;
  cursor: pointer;
  color: inherit;
  transition: background .14s cubic-bezier(.2, 0, 0, 1), transform .14s cubic-bezier(.2, 0, 0, 1), box-shadow .18s cubic-bezier(.2, 0, 0, 1), border-color .14s ease;
}
#piulink-demo button:disabled { cursor: not-allowed; opacity: .78; }
#piulink-demo button:active:not(:disabled) { transform: scale(.982); }
#piulink-demo :focus { outline: none; }
#piulink-demo :focus-visible { outline: 2px solid var(--piu-focus); outline-offset: 2px; }
#piulink-demo svg { stroke-width: 1.7; flex: none; vertical-align: middle; }
#piulink-demo h1, #piulink-demo h2, #piulink-demo h3, #piulink-demo p { margin: 0; }
#piulink-demo h3 { font-size: 15px; }
#piulink-demo small { font-size: 11.5px; }

#p-stage {
  position: relative;
  flex: 1;
  display: flex;
  align-items: center;
  justify-content: center;
  width: 100%;
  height: 100%;
  overflow: hidden;
  background: var(--piu-bg);
  isolation: isolate;
}

.p-wallpaper {
  position: absolute;
  inset: -7%;
  overflow: hidden;
  pointer-events: none;
  background: linear-gradient(132deg, var(--piu-bg-cool) 0%, var(--piu-bg) 48%, var(--piu-bg-warm) 100%);
  transform: translate(0, 0) scale(1.04);
  transition: transform 1.7s cubic-bezier(.22, .65, .25, 1), background .24s ease;
}
.p-wallpaper-fold { position: absolute; transition: background .24s ease, opacity .24s ease; }
.p-fold-cool {
  width: 99%; height: 132%; left: -57%; top: 9%;
  border-radius: 43% 49% 45% 48%;
  transform: rotate(-24deg);
  background: linear-gradient(113deg, #385b66 8%, #547680 47%, #afc6cc 90%);
  box-shadow: inset -18px -2px 30px #e9f4f338, 35px 18px 70px #314c4e15;
}
.p-fold-light {
  width: 115%; height: 135%; left: 20%; top: -90%;
  border-radius: 45% 48% 44% 47%;
  transform: rotate(17deg);
  background: linear-gradient(145deg, #ede9e2 20%, #f6f3ed 67%, #c4c3ba 100%);
  box-shadow: 0 13px 30px #3b5c5914, inset 0 -2px 0 #ffffff75;
}
.p-fold-warm {
  width: 110%; height: 98%; right: -52%; bottom: -72%;
  border-radius: 48% 51% 45% 41%;
  transform: rotate(-16deg);
  background: linear-gradient(120deg, #d7ddde 0%, #ebeef0 50%, #f6f7f7 95%);
  box-shadow: 0 -15px 40px #69766f0c, inset 0 2px 0 #ffffff66;
}
#piulink-demo[data-piu-theme="dark"] .p-fold-cool {
  background: linear-gradient(118deg, #132c34 10%, #1d3c46 52%, #244650 92%);
  box-shadow: inset -18px -2px 30px rgba(144, 195, 205, 0.06), 35px 18px 70px rgba(0, 0, 0, 0.35);
}
#piulink-demo[data-piu-theme="dark"] .p-fold-light {
  background: linear-gradient(145deg, #1a2d34 20%, #23383f 65%, #16242a 100%);
  box-shadow: 0 13px 30px rgba(0, 0, 0, 0.25), inset 0 -2px 0 rgba(255, 255, 255, 0.05);
}
#piulink-demo[data-piu-theme="dark"] .p-fold-warm {
  background: linear-gradient(120deg, #17272d 0%, #242d2c 52%, #1d2528 95%);
  box-shadow: 0 -15px 40px rgba(0, 0, 0, 0.22);
}
@media (prefers-color-scheme: dark) {
  #piulink-demo[data-piu-theme="system"] .p-fold-cool {
    background: linear-gradient(118deg, #132c34 10%, #1d3c46 52%, #244650 92%);
    box-shadow: inset -18px -2px 30px rgba(144, 195, 205, 0.06), 35px 18px 70px rgba(0, 0, 0, 0.35);
  }
  #piulink-demo[data-piu-theme="system"] .p-fold-light {
    background: linear-gradient(145deg, #1a2d34 20%, #23383f 65%, #16242a 100%);
    box-shadow: 0 13px 30px rgba(0, 0, 0, 0.25), inset 0 -2px 0 rgba(255, 255, 255, 0.05);
  }
  #piulink-demo[data-piu-theme="system"] .p-fold-warm {
    background: linear-gradient(120deg, #17272d 0%, #242d2c 52%, #1d2528 95%);
    box-shadow: 0 -15px 40px rgba(0, 0, 0, 0.22);
  }
}

#p-window {
  position: relative;
  z-index: 1;
  display: flex;
  flex-direction: column;
  width: 100%;
  height: 100%;
  overflow: hidden;
  background: transparent;
  isolation: isolate;
  transition: opacity .2s, transform .2s;
}
#p-window::before {
  content: "";
  position: absolute;
  inset: 0;
  z-index: -1;
  border-radius: inherit;
  pointer-events: none;
  background: var(--piu-window-wash);
  -webkit-backdrop-filter: blur(var(--piu-blur)) saturate(114%);
  backdrop-filter: blur(var(--piu-blur)) saturate(114%);
}
#p-window::after {
  content: "";
  position: absolute;
  inset: 0;
  z-index: 70;
  border-radius: inherit;
  pointer-events: none;
  box-shadow: inset 1px 1px 0 var(--piu-glass-edge), inset -1px -1px 0 rgba(255, 255, 255, 0.08);
}

#p-titlebar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex: none;
  height: 50px;
  padding-left: clamp(24px, 2.5vw, 32px);
  background: linear-gradient(90deg, rgba(255, 255, 255, 0.14), rgba(255, 255, 255, 0.03));
  border-bottom: 1px solid var(--line);
  cursor: default;
}
.p-topbar-right {
  display: flex;
  align-items: center;
  gap: 10px;
  height: 100%;
  flex: none;
}
.p-topbar-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  padding-right: clamp(24px, 2.5vw, 32px);
}
.p-topbar-actions.has-window-controls {
  padding-right: 4px;
}
#piulink-demo .p-topbar-actions [data-act="new"],
#piulink-demo .p-homebar [data-act="new"] {
  min-height: 32px;
  padding: 5px 13px;
  border-radius: 999px;
  background: var(--piu-glass);
  border: 1px solid var(--piu-glass-edge);
  box-shadow: var(--piu-shadow-soft);
  font-size: 12.5px;
  font-weight: 500;
}
#piulink-demo .p-topbar-actions [data-act="new"]:hover,
#piulink-demo .p-homebar [data-act="new"]:hover { background: var(--piu-glass-hover); }
.p-brand-wrap { display: flex; align-items: center; gap: 10px; min-width: 0; }
.p-brand { display: flex; align-items: center; gap: 9px; font-weight: 600; }
#piulink-demo .p-brand-btn {
  display: inline-flex;
  align-items: center;
  gap: 9px;
  min-height: 32px;
  padding: 4px 10px 4px 5px;
  border-radius: 11px;
  background: transparent;
  font-weight: 600;
}
#piulink-demo .p-brand-btn:hover {
  background: var(--piu-glass);
  box-shadow: inset 0 1px 0 var(--piu-glass-edge);
}
.p-brand-tag {
  padding: 1px 7px;
  border-radius: 999px;
  background: var(--piu-glass-soft);
  border: 1px solid var(--piu-glass-edge);
  color: var(--muted);
  font-size: 11px;
  font-weight: 500;
}
.p-brand-icon {
  display: grid;
  place-items: center;
  width: 26px;
  height: 26px;
  border-radius: 8px;
  background: var(--piu-glass);
  border: 1px solid var(--piu-glass-edge);
  box-shadow: inset 0 1px 0 var(--piu-glass-edge);
  color: var(--ink);
}
.p-window-controls { display: flex; align-items: center; height: 100%; gap: 0; }
.p-window-controls .p-icon-button { width: 44px; height: 100%; border-radius: 0; min-height: 0; }
.p-window-controls button:last-child:hover { background: #ae5550; color: white; }

#p-home {
  display: flex;
  flex-direction: column;
  flex: 1;
  min-height: 0;
  padding: clamp(10px, 1.8vh, 20px) clamp(24px, 4vw, 48px) 0;
  transition: filter .22s ease, opacity .22s ease, transform .24s cubic-bezier(.22, 1, .36, 1);
}
#piulink-demo:not(.p-solid) #p-window.is-modal-open #p-home {
  filter: blur(12px) saturate(1.04);
  opacity: 0.62;
  transform: scale(0.992);
  pointer-events: none;
}
#piulink-demo:not(.p-solid) #p-window.is-heavy-modal #p-home {
  filter: blur(26px) saturate(1.08);
  opacity: 0.25;
  transform: scale(0.986);
}
.p-homebar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex: none;
  width: 100%;
  max-width: min(1280px, 100%);
  margin-inline: auto;
}
.p-home-label {
  font-size: clamp(20px, 2vw, 24px);
  font-weight: 600;
  color: var(--ink);
  letter-spacing: -.3px;
}
.p-homebar > div { display: flex; align-items: center; gap: 10px; }
#piulink-demo .p-homebar [data-act="new"] {
  min-height: 36px;
  padding: 6px 14px;
  border-radius: 999px;
  background: var(--piu-glass);
  border: 1px solid var(--piu-glass-edge);
  box-shadow: var(--piu-shadow-soft);
  font-size: 13px;
  font-weight: 500;
}
#piulink-demo .p-homebar [data-act="new"]:hover { background: var(--piu-glass-hover); }
.p-homebar [data-act="settings"] {
  background: var(--piu-glass);
  border: 1px solid var(--piu-glass-edge);
  border-radius: 50%;
}
.p-settings-split { position: relative; display: inline-flex; align-items: center; padding-bottom: 6px; margin-bottom: -6px; }
#piulink-demo .p-settings-trigger {
  display: inline-flex; align-items: center; gap: 6px;
  min-height: 32px; padding: 5px 11px; border-radius: 999px;
  background: var(--piu-glass-soft); border: 1px solid var(--piu-glass-edge);
  box-shadow: var(--piu-shadow-soft);
  font-size: 12.5px; font-weight: 500;
}
#piulink-demo .p-settings-trigger:hover { background: var(--piu-glass-hover); }
.p-settings-popover {
  position: absolute; right: 0; top: 100%; z-index: 45;
  width: 248px; padding: 7px; border-radius: var(--piu-radius-menu);
  background: var(--piu-surface-elevated);
  border: 1px solid var(--piu-glass-edge);
  -webkit-backdrop-filter: blur(28px) saturate(135%);
  backdrop-filter: blur(28px) saturate(135%);
  box-shadow: var(--piu-shadow);
  opacity: 0; visibility: hidden; pointer-events: none;
  transform: translateY(-4px) scale(0.97);
  transition: opacity .16s ease, transform .16s ease, visibility .16s;
}
.p-settings-split:hover .p-settings-popover,
.p-settings-split:focus-within .p-settings-popover {
  opacity: 1; visibility: visible; pointer-events: auto;
  transform: translateY(0) scale(1);
}
#piulink-demo .p-settings-pop-item {
  display: flex; align-items: center; gap: 10px; width: 100%;
  padding: 9px 11px; border-radius: 10px; background: transparent; text-align: left;
}
#piulink-demo .p-settings-pop-item:hover { background: var(--line); }
.p-settings-pop-item span { flex: 1; min-width: 0; }
.p-settings-pop-item strong { display: block; font-size: 13px; font-weight: 600; }
.p-settings-pop-item small { display: block; font-size: 11px; color: var(--muted); }

/* Responsive Fluid Home Grid */
.p-home-shell {
  width: 100%;
  max-width: min(1280px, 100%);
  margin: clamp(8px, 1.5vh, 18px) auto 0;
  display: flex;
  flex-direction: column;
  gap: clamp(14px, 2vh, 22px);
}
.p-home-shell.is-few-devices {
  margin: auto;
  padding-bottom: clamp(18px, 4.5vh, 46px);
}
.p-home-top {
  display: grid;
  grid-template-columns: minmax(0, 1.62fr) minmax(280px, 1fr);
  gap: clamp(16px, 2.2vw, 26px);
  align-items: stretch;
}
.p-home-shell.is-few-devices .p-home-top > .p-hero-card,
.p-home-shell.is-few-devices .p-home-top > .p-empty,
.p-home-shell.is-few-devices .p-home-top > .p-host-home-card {
  min-height: clamp(320px, 38vh, 344px);
}
.p-home-shell.is-few-devices .p-hero {
  min-height: 236px;
}
.p-home-shell.is-few-devices .p-device-art,
.p-home-shell.is-few-devices .p-display-object {
  width: clamp(168px, 18vw, 224px);
  height: clamp(128px, 13.6vw, 170px);
}
.p-home-top > .p-empty { min-height: 236px; padding: clamp(20px, 2.4vw, 28px); gap: 12px; }
@media (max-width: 900px) {
  .p-home-top { grid-template-columns: 1fr; }
  .p-home-shell.is-few-devices {
    margin: 8px auto 0;
    padding-bottom: 0;
  }
  .p-home-shell.is-few-devices .p-home-top > .p-hero-card,
  .p-home-shell.is-few-devices .p-home-top > .p-empty,
  .p-home-shell.is-few-devices .p-home-top > .p-host-home-card {
    min-height: 0;
  }
  .p-home-shell.is-few-devices .p-hero { min-height: 170px; }
  .p-home-shell.is-few-devices .p-device-art,
  .p-home-shell.is-few-devices .p-display-object {
    width: clamp(132px, 16vw, 184px);
    height: clamp(100px, 12vw, 140px);
  }
}
@media (max-height: 679px) {
  #p-home { padding-top: 8px; }
  .p-home-shell { gap: 12px; }
  .p-home-shell.is-few-devices {
    margin: 4px auto 0;
    padding-bottom: 0;
  }
  .p-home-shell.is-few-devices .p-home-top > .p-hero-card,
  .p-home-shell.is-few-devices .p-home-top > .p-empty,
  .p-home-shell.is-few-devices .p-home-top > .p-host-home-card {
    min-height: 0;
  }
  .p-hero-card, .p-host-home-card { padding: 16px 20px; }
  .p-home-shell.is-few-devices .p-hero, .p-hero { min-height: 150px; }
  .p-footer-bar { padding: 8px 0 10px; }
}
#p-home-content {
  flex: 1;
  min-height: 0;
  overflow: auto;
  display: flex;
  flex-direction: column;
  padding: 10px 0 18px;
  scrollbar-width: thin;
  scrollbar-color: var(--line) transparent;
}

.p-eyebrow { display: flex; align-items: center; gap: 7px; color: var(--muted); font-size: 13px; margin-bottom: 8px; }
.p-status { display: inline-flex; align-items: center; gap: 6px; color: #42735d; }
#piulink-demo[data-piu-theme="dark"] .p-status { color: #8ad1ae; }
@media (prefers-color-scheme: dark) {
  #piulink-demo[data-piu-theme="system"] .p-status { color: #8ad1ae; }
}
.p-status.offline { color: var(--muted); }
.p-dot { display: inline-block; flex: none; width: 6px; height: 6px; border-radius: 50%; background: #9ba5a8; }
.p-dot.online { background: #608f75; }
.p-dot.pending, .p-dot.warning { background: #b58f50; }

.p-hero-card {
  position: relative;
  margin-top: 0;
  padding: clamp(20px, 2.4vw, 28px) clamp(22px, 2.8vw, 32px);
  border-radius: var(--piu-radius-panel);
  background: var(--piu-glass);
  border: 1px solid var(--piu-glass-edge);
  -webkit-backdrop-filter: blur(var(--piu-blur)) saturate(118%);
  backdrop-filter: blur(var(--piu-blur)) saturate(118%);
  box-shadow: var(--piu-shadow);
  display: flex;
  flex-direction: column;
  justify-content: center;
}
#piulink-demo .p-hero-more {
  position: absolute;
  top: 16px;
  right: 16px;
  z-index: 2;
  width: 32px;
  height: 32px;
  min-height: 32px;
  border-radius: 50%;
  background: var(--piu-glass-soft);
  border: 1px solid var(--piu-glass-edge);
  color: var(--ink);
}
#piulink-demo .p-hero-more:hover {
  background: var(--piu-glass-hover);
}
.p-hero {
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto;
  align-items: center;
  gap: clamp(14px, 2vw, 24px);
  min-height: 184px;
  padding: 2px 0;
}
.p-hero-text { position: relative; z-index: 1; min-width: 0; }
.p-hero-text h1 {
  font-size: clamp(24px, 2.7vw, 34px);
  font-weight: 600;
  letter-spacing: -.6px;
  margin-bottom: 6px;
  overflow-wrap: anywhere;
  line-height: 1.18;
}

.p-device-art {
  position: relative;
  display: grid;
  place-items: center;
  justify-self: center;
  width: clamp(140px, 16vw, 196px);
  max-width: 100%;
  height: clamp(106px, 12.2vw, 148px);
  flex: none;
}
.p-hero .p-device-art {
  margin-right: clamp(4px, 1vw, 14px);
}
.p-host-home-card {
  display: flex;
  flex-direction: column;
  justify-content: center;
  gap: 0;
  min-width: 0;
  padding: clamp(20px, 2.2vw, 26px) clamp(20px, 2.4vw, 26px);
  border-radius: var(--piu-radius-panel);
  background: var(--piu-glass);
  border: 1px solid var(--piu-glass-edge);
  -webkit-backdrop-filter: blur(var(--piu-blur)) saturate(118%);
  backdrop-filter: blur(var(--piu-blur)) saturate(118%);
  box-shadow: var(--piu-shadow);
}
.p-host-home-head { margin-bottom: 10px; }
.p-host-home-head h2 { font-size: clamp(17px, 1.5vw, 19px); font-weight: 600; letter-spacing: -.2px; color: var(--ink); }
.p-host-sub { display: block; margin-top: 4px; font-size: 12.5px; color: var(--muted); line-height: 1.45; }
.p-host-toggle-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 10px 0 12px;
}
.p-host-toggle-row strong { font-size: 14px; font-weight: 600; color: var(--ink); }
.p-invite-inline {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 10px;
  padding: 6px 0 12px;
}
.p-qr-inline-frame {
  width: 140px;
  height: 140px;
  padding: 6px;
  border-radius: 14px;
  display: grid;
  place-items: center;
  background: #ffffff;
  border: 1px solid rgba(40, 83, 92, 0.14);
  box-shadow: 0 6px 16px rgba(24, 46, 56, 0.08);
}
.p-qr-inline-wait {
  width: 140px;
  height: 140px;
  padding: 12px;
  border-radius: 14px;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 6px;
  text-align: center;
  color: var(--muted);
  font-size: 11.5px;
  background: var(--piu-input-bg);
  border: 1px dashed var(--line);
}
.p-invite-inline-actions {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  width: 100%;
}
.p-invite-view-wrap {
  display: none;
  justify-content: center;
  padding: 2px 0 14px;
}
@media (max-width: 900px), (max-height: 659px) {
  .p-invite-inline { display: none; }
  .p-invite-view-wrap { display: flex; }
}
#piulink-demo .p-invite-view-pill {
  min-height: 36px;
  padding: 7px 24px;
  border-radius: 999px;
  background: var(--piu-glass-soft);
  border: 1px solid var(--piu-glass-edge);
  box-shadow: var(--piu-shadow-soft);
  color: var(--ink);
  font-size: 13px;
  font-weight: 500;
  display: inline-flex;
  align-items: center;
  gap: 7px;
}
#piulink-demo .p-invite-view-pill:hover {
  background: var(--piu-glass-hover);
  transform: translateY(-1px);
}
.p-host-footer-rows {
  display: flex;
  flex-direction: column;
  border-top: 1px solid var(--line);
  padding-top: 8px;
}
#piulink-demo .p-host-row-btn {
  display: flex;
  align-items: center;
  gap: 10px;
  width: calc(100% + 12px);
  margin-inline: -6px;
  min-height: 36px;
  padding: 8px 8px;
  border-radius: 10px;
  background: transparent;
  text-align: left;
  color: var(--ink);
  font-size: 13.5px;
  font-weight: 500;
}
#piulink-demo .p-host-row-btn:hover { background: var(--line); }
#piulink-demo .p-host-row-btn span { flex: 1; min-width: 0; }
#piulink-demo .p-host-row-btn svg:last-child { color: var(--muted); transition: transform .18s ease; }
#piulink-demo .p-host-row-btn:hover svg:last-child { transform: translateX(2px); }
.p-home-skill-hint {
  flex: none;
  display: flex;
  align-items: center;
  justify-content: center;
  flex-wrap: wrap;
  gap: 4px 10px;
  width: 100%;
  max-width: min(1280px, 100%);
  margin-inline: auto;
  padding: 0 0 12px;
  background: transparent;
  border: none;
  font-size: 11.5px;
  line-height: 1.5;
  color: var(--muted);
  opacity: 0.72;
  text-align: center;
}
.p-home-skill-link {
  appearance: none;
  background: transparent;
  border: none;
  padding: 0;
  font: inherit;
  font-weight: 500;
  color: inherit;
  text-decoration: underline;
  text-underline-offset: 2px;
  cursor: pointer;
}
.p-home-skill-link:hover {
  opacity: 1;
  color: var(--ink);
}

/* D03 Invite Modal & QR */
.p-qr-modal-stage {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 12px;
  padding: 2px 0 4px;
}
.p-qr-subtitle { font-size: 13.5px; font-weight: 600; color: var(--ink); text-align: center; }
.p-qr-caption { font-size: 12.5px; color: var(--muted); text-align: center; }
.p-qr-footer-note { font-size: 11.5px; color: var(--muted); text-align: center; margin-top: 2px; }
.p-qr-modal-frame {
  width: 196px; height: 196px; padding: 8px; border-radius: 16px;
  display: grid; place-items: center; margin-inline: auto;
  background: #ffffff; border: 1px solid rgba(40, 83, 92, 0.14);
  box-shadow: 0 8px 22px rgba(24, 46, 56, 0.10);
}
.p-qr-modal-wait {
  width: 196px; height: 196px; padding: 14px; border-radius: 16px;
  display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 8px;
  margin-inline: auto; text-align: center; color: var(--muted);
  background: var(--piu-input-bg); border: 1px dashed var(--line);
}
.p-host-link-input { width: 100%; padding: 9px 12px; font-size: 11.5px; text-align: left; color: var(--muted); }
.p-host-qr-actions { display: flex; flex-direction: column; gap: 8px; width: 100%; }
#piulink-demo .p-host-qr-actions .p-btn { width: 100%; min-height: 40px; padding: 9px 14px; font-size: 13.5px; white-space: nowrap; }
.p-host-qr-secondary-row { display: flex; align-items: center; justify-content: center; gap: 12px; width: 100%; }
#piulink-demo .p-host-qr-secondary-row .p-btn { width: auto; min-height: 34px; font-size: 12.5px; padding: 6px 12px; }
.p-host-status-grid {
  display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 7px;
  margin-bottom: 12px;
}
@media (max-width: 600px) { .p-host-status-grid { grid-template-columns: repeat(2, minmax(0, 1fr)); } }
.p-host-stat {
  padding: 8px 10px; border-radius: 12px;
  background: var(--piu-glass-soft); border: 1px solid var(--piu-glass-edge);
  min-width: 0;
}
.p-host-stat small { display: block; font-size: 10.5px; color: var(--muted); }
.p-host-stat strong {
  display: block; font-size: 12px; font-weight: 600; color: var(--ink);
  margin-top: 2px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
}

/* Monitor Artwork (Light + Dark) */
.p-display-object {
  position: relative;
  width: clamp(140px, 16vw, 196px);
  max-width: 100%;
  height: clamp(106px, 12.2vw, 148px);
}
.p-glass-screen {
  position: absolute;
  inset: 0 4px 24px;
  display: grid;
  place-items: center;
  border-radius: 12px;
  overflow: hidden;
  border: 4px solid #f7fbfc;
  background: linear-gradient(155deg, #e9f3f6 0%, #c6dce5 55%, #d6e7ee 100%);
  box-shadow: 0 0 0 1px rgba(48, 78, 90, 0.14), inset 0 1px 0 rgba(255, 255, 255, 0.85), 0 12px 26px rgba(32, 58, 68, 0.14);
  color: #3a596a9c;
}
.p-glass-screen::after {
  content: "";
  position: absolute;
  inset: 0;
  border-radius: inherit;
  background: linear-gradient(135deg, rgba(255, 255, 255, 0.44) 0%, rgba(255, 255, 255, 0.10) 44%, transparent 45%);
  pointer-events: none;
}
.p-glass-neck {
  position: absolute; left: calc(50% - 12px); bottom: 7px; width: 24px; height: 21px;
  background: linear-gradient(180deg, #cfdce1 0%, #edf3f5 55%, #f8fbfc 100%);
  border-inline: 1px solid rgba(56, 86, 98, 0.12);
  border-radius: 0 0 6px 6px;
}
.p-glass-foot {
  position: absolute; left: calc(50% - 36px); bottom: 0; width: 72px; height: 10px;
  background: linear-gradient(180deg, #ffffff 0%, #dbe5e9 100%);
  border: 1px solid rgba(56, 86, 98, 0.12);
  border-radius: 999px;
  box-shadow: 0 6px 14px rgba(30, 56, 66, 0.20), 0 1px 2px rgba(30, 56, 66, 0.10);
}
#piulink-demo[data-piu-theme="dark"] .p-glass-screen {
  border-color: #7c929a;
  background: linear-gradient(155deg, #324c57 0%, #1c3039 58%, #253d47 100%);
  box-shadow: 0 0 0 1px rgba(255, 255, 255, 0.14), inset 0 1px 0 rgba(255, 255, 255, 0.16), 0 14px 28px rgba(0, 0, 0, 0.36);
}
#piulink-demo[data-piu-theme="dark"] .p-glass-screen::after {
  background: linear-gradient(135deg, rgba(255, 255, 255, 0.12) 0%, rgba(255, 255, 255, 0.03) 44%, transparent 45%);
}
#piulink-demo[data-piu-theme="dark"] .p-glass-neck {
  background: linear-gradient(180deg, #5e737b 0%, #8398a0 55%, #6d8189 100%);
  border-inline-color: rgba(255, 255, 255, 0.14);
}
#piulink-demo[data-piu-theme="dark"] .p-glass-foot {
  background: linear-gradient(180deg, #98acb4 0%, #61757d 100%);
  border-color: rgba(255, 255, 255, 0.18);
  box-shadow: 0 8px 18px rgba(0, 0, 0, 0.42);
}
@media (prefers-color-scheme: dark) {
  #piulink-demo[data-piu-theme="system"] .p-glass-screen {
    border-color: #7c929a;
    background: linear-gradient(155deg, #324c57 0%, #1c3039 58%, #253d47 100%);
    box-shadow: 0 0 0 1px rgba(255, 255, 255, 0.14), inset 0 1px 0 rgba(255, 255, 255, 0.16), 0 14px 28px rgba(0, 0, 0, 0.36);
  }
  #piulink-demo[data-piu-theme="system"] .p-glass-screen::after {
    background: linear-gradient(135deg, rgba(255, 255, 255, 0.12) 0%, rgba(255, 255, 255, 0.03) 44%, transparent 45%);
  }
  #piulink-demo[data-piu-theme="system"] .p-glass-neck {
    background: linear-gradient(180deg, #5e737b 0%, #8398a0 55%, #6d8189 100%);
    border-inline-color: rgba(255, 255, 255, 0.14);
  }
  #piulink-demo[data-piu-theme="system"] .p-glass-foot {
    background: linear-gradient(180deg, #98acb4 0%, #61757d 100%);
    border-color: rgba(255, 255, 255, 0.18);
    box-shadow: 0 8px 18px rgba(0, 0, 0, 0.42);
  }
}

.p-connect-row { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; margin-top: 18px; }
#piulink-demo .p-connect-button.p-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 9px;
  min-width: 170px;
  min-height: 44px;
  padding: 10px 22px;
  border-radius: var(--piu-radius-control);
  background: var(--piu-primary);
  color: var(--piu-on-primary);
  border: 1px solid rgba(255, 255, 255, 0.16);
  box-shadow: 0 8px 20px rgba(30, 62, 70, 0.20);
  font-size: 14.5px;
  font-weight: 600;
}
#piulink-demo .p-connect-button.p-btn:hover {
  background: var(--piu-primary-hover);
  color: var(--piu-on-primary);
  box-shadow: 0 10px 24px rgba(24, 52, 60, 0.26);
}
#piulink-demo .p-connect-button svg { transition: transform .18s ease; }
#piulink-demo .p-connect-button:hover svg:not(.p-spinner) { transform: translate(2px, -1px); }
.p-cancel { background: transparent; padding: 10px 12px; }
.p-progress {
  height: 3px;
  max-width: 280px;
  background: var(--line);
  border-radius: 3px;
  overflow: hidden;
  margin-top: 12px;
}
.p-progress:not(.is-active) { display: none; }
.p-progress > span {
  display: block; height: 100%; width: 100%;
  background: var(--piu-primary); border-radius: inherit;
  transform-origin: left; transition: transform .45s;
}
.p-mini-progress {
  height: 3px; background: var(--line); border-radius: 3px; overflow: hidden; margin-top: 8px;
}
.p-mini-progress > span {
  display: block; height: 100%; background: var(--piu-primary); border-radius: inherit; transition: width .35s;
}

.p-connect-status { margin: 8px 0 0; color: var(--muted); font-size: 13px; }
.p-devices-section { width: 100%; min-width: 0; }
.p-section-head { font-size: 13px; font-weight: 500; color: var(--muted); margin: 0 2px 12px; }
.p-device-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(100%, 280px), 1fr));
  gap: clamp(12px, 1.6vw, 20px);
}
.p-device-grid.is-compact { gap: 10px; }
.p-device-card {
  display: flex;
  align-items: center;
  gap: 4px;
  border-radius: var(--piu-radius-tile);
  background: var(--piu-glass-soft);
  border: 1px solid var(--piu-glass-edge);
  -webkit-backdrop-filter: blur(14px) saturate(112%);
  backdrop-filter: blur(14px) saturate(112%);
  box-shadow: var(--piu-shadow-soft);
  transition: background .16s ease, border-color .16s ease, box-shadow .16s ease;
}
.p-device-card:hover {
  background: var(--piu-glass-hover);
  box-shadow: var(--piu-shadow);
}
.p-device-main {
  display: flex; align-items: center; gap: 13px; flex: 1; min-width: 0;
  text-align: left; background: transparent; border-radius: var(--piu-radius-tile); padding: 15px 18px; font-weight: 500;
}
.p-device-grid.is-compact .p-device-main { padding: 11px 14px; }
.p-device-chevron { color: var(--muted); transition: transform .18s ease; }
.p-device-card:hover .p-device-chevron { transform: translateX(2px); }
.p-device-group {
  margin-top: 16px; padding: 12px 18px 6px; border-radius: var(--piu-radius-tile);
  background: var(--piu-glass-soft); border: 1px solid var(--piu-glass-edge);
  -webkit-backdrop-filter: blur(14px) saturate(112%); backdrop-filter: blur(14px) saturate(112%);
}
.p-other-head { display: flex; justify-content: space-between; align-items: center; margin: 4px 4px 8px; color: var(--muted); font-size: 12px; }
.p-device-row { display: flex; align-items: center; gap: 12px; border-bottom: 1px solid var(--line); padding: 8px 0; }
.p-device-group .p-device-row:last-child { border-bottom: 0; }
.p-device-main.is-selected { background: var(--piu-glass); }
.p-device-group .p-device-main:hover, .p-ghost:hover, .p-icon-button:hover, .p-host-entry:hover { background: var(--line); }
.p-device-name { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.p-device-meta { display: flex; align-items: center; gap: 6px; color: var(--muted); white-space: nowrap; }

/* Bottom Footer & Skill Export CTA */
.p-footer-bar {
  flex: none;
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex-wrap: wrap;
  gap: 10px 16px;
  width: 100%;
  max-width: min(1280px, 100%);
  margin-inline: auto;
  margin-top: 0;
  padding: 12px 0 16px;
  border-top: 1px solid var(--line);
}
#piulink-demo .p-host-entry {
  display: inline-flex; align-items: center; justify-content: flex-start; gap: 8px;
  width: auto; margin-top: 0; padding: 8px 12px; border-radius: 11px;
  background: var(--piu-glass-soft); border: 1px solid var(--piu-glass-edge);
  text-align: left; color: var(--muted);
}
#piulink-demo .p-host-entry:hover { background: var(--piu-glass-hover); color: var(--ink); }
.p-community-strip {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 7px;
  margin-left: auto;
}
#piulink-demo .p-community-pill {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  min-height: 32px;
  padding: 5px 11px;
  border-radius: 999px;
  background: var(--piu-glass-soft);
  border: 1px solid var(--piu-glass-edge);
  color: var(--muted);
  font-size: 12px;
  font-weight: 500;
}
#piulink-demo .p-community-pill:hover {
  background: var(--piu-glass-hover);
  color: var(--ink);
  box-shadow: var(--piu-shadow-soft);
}
#piulink-demo .p-community-pill.is-accent {
  color: var(--accent);
  background: var(--piu-glass);
  border-color: var(--piu-glass-edge);
}
#piulink-demo .p-community-pill.p-skill-export-btn {
  background: var(--piu-primary);
  border-color: transparent;
  color: var(--piu-on-primary);
  font-weight: 600;
  padding: 5px 13px;
  box-shadow: var(--piu-shadow-soft);
}
#piulink-demo .p-community-pill.p-skill-export-btn:hover {
  background: var(--piu-primary-hover);
  color: var(--piu-on-primary);
  transform: translateY(-1px);
}

.p-empty {
  display: flex; flex-direction: column; align-items: center; justify-content: center;
  min-height: 290px; text-align: center; gap: 14px; padding: 26px 24px;
  border-radius: var(--piu-radius-panel);
  background: var(--piu-glass);
  border: 1px solid var(--piu-glass-edge);
  -webkit-backdrop-filter: blur(var(--piu-blur)) saturate(118%);
  backdrop-filter: blur(var(--piu-blur)) saturate(118%);
  box-shadow: var(--piu-shadow);
}
.p-empty h1 { font-size: clamp(22px, 2.4vw, 26px); font-weight: 600; }

#piulink-demo .p-btn { display: inline-flex; align-items: center; justify-content: center; gap: 8px; min-height: 36px; border-radius: var(--piu-radius-control); padding: 8px 16px; white-space: nowrap; cursor: pointer; font-weight: 500; }
#piulink-demo .p-primary { background: var(--piu-primary); color: var(--piu-on-primary); }
#piulink-demo .p-primary:hover:not(:disabled) { background: var(--piu-primary-hover); color: var(--piu-on-primary); }
#piulink-demo .p-primary:disabled { background: var(--piu-disabled-bg); color: var(--piu-disabled-text); opacity: 1; }
#piulink-demo .p-secondary { background: var(--piu-glass-soft); border: 1px solid var(--piu-glass-edge); color: var(--ink); }
#piulink-demo .p-secondary:hover:not(:disabled) { background: var(--piu-glass-hover); }
#piulink-demo .p-ghost { background: transparent; color: var(--ink); }
.p-icon-button { display: inline-flex; align-items: center; justify-content: center; width: 36px; height: 36px; flex: none; background: transparent; }
#p-feature-menu {
  background: var(--piu-glass-soft); border: 1px solid var(--piu-glass-edge); border-radius: 50%;
  -webkit-backdrop-filter: blur(12px); backdrop-filter: blur(12px);
}
.p-text-button { display: inline-flex; align-items: center; gap: 6px; padding: 6px 8px; background: var(--piu-glass-soft); border-radius: 8px; font-weight: 600; }
.p-text-button:hover { background: var(--piu-glass-hover); }
#piulink-demo .p-danger { background: var(--piu-error-bg); color: var(--piu-error); }
#piulink-demo .p-danger:hover { filter: brightness(0.96); }
.p-wide { width: 100%; margin-top: 15px; }

.p-field {
  display: block; width: 100%; padding: 10px 12px;
  border: 1px solid var(--piu-input-border); border-radius: var(--piu-radius-control);
  background: var(--piu-input-bg); color: var(--ink); user-select: text;
}
.p-field::placeholder { color: var(--muted); opacity: 0.72; }
.p-form-field { display: block; margin: 13px 0 6px; font-size: 13px; font-weight: 500; }
.p-form-error { color: var(--piu-error); margin-top: 8px; font-size: 12px; }
.p-note { color: var(--muted); font-size: 12px; line-height: 1.65; margin-top: 10px; }
.p-divider-label { display: flex; align-items: center; gap: 12px; margin: 18px 0 10px; color: var(--muted); font-size: 11.5px; }
.p-divider-label::before, .p-divider-label::after { content: ""; height: 1px; flex: 1; background: var(--line); }

/* D02 Segmented Toggle & Multiline Invite Paste Box */
.p-segmented {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 4px;
  padding: 4px;
  border-radius: var(--piu-radius-control);
  background: var(--line);
  border: 1px solid var(--piu-glass-edge);
  margin: 10px 0 14px;
}
#piulink-demo .p-seg-btn {
  min-height: 32px;
  padding: 6px 12px;
  border-radius: 9px;
  background: transparent;
  color: var(--muted);
  font-size: 13px;
  font-weight: 500;
}
#piulink-demo .p-seg-btn.is-active {
  background: var(--piu-surface-elevated);
  color: var(--ink);
  font-weight: 600;
  box-shadow: var(--piu-shadow-soft);
}
.p-invite-box {
  position: relative;
  display: flex;
  flex-direction: column;
}
.p-invite-textarea {
  min-height: 92px;
  resize: vertical;
  padding-right: 42px;
  line-height: 1.5;
}
#piulink-demo .p-invite-paste-btn {
  position: absolute;
  top: 8px;
  right: 8px;
  width: 32px;
  height: 32px;
  min-height: 32px;
  border-radius: 9px;
  background: var(--piu-glass-soft);
  border: 1px solid var(--piu-glass-edge);
  color: var(--muted);
}
#piulink-demo .p-invite-paste-btn:hover { background: var(--piu-glass-hover); color: var(--ink); }
#piulink-demo .p-advanced-toggle {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  min-height: 30px;
  padding: 4px 6px;
  margin-top: 8px;
  background: transparent;
  color: var(--muted);
  font-size: 12.5px;
  font-weight: 500;
}
#piulink-demo .p-advanced-toggle:hover { color: var(--ink); background: var(--line); }

/* D08 Theme Preview Grid */
.p-theme-grid {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 12px;
  margin-top: 8px;
}
@media (max-width: 540px) {
  .p-theme-grid { grid-template-columns: 1fr; }
}
#piulink-demo .p-theme-card {
  position: relative;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 8px;
  padding: 10px;
  border-radius: 16px;
  background: var(--piu-glass-soft);
  border: 1.5px solid var(--piu-glass-edge);
  text-align: center;
}
#piulink-demo .p-theme-card:hover { background: var(--piu-glass-hover); }
#piulink-demo .p-theme-card.is-active {
  border-color: var(--piu-primary);
  box-shadow: 0 0 0 1px var(--piu-primary);
}
.p-theme-thumb {
  position: relative;
  width: 100%;
  aspect-ratio: 16 / 10;
  border-radius: 10px;
  overflow: hidden;
  border: 1px solid rgba(120, 145, 154, 0.25);
  display: grid;
  grid-template-columns: 1.45fr 1fr;
  gap: 6px;
  padding: 8px;
}
.p-theme-thumb.is-light { background: linear-gradient(135deg, #c6d7dc, #eef2f0); }
.p-theme-thumb.is-dark { background: linear-gradient(135deg, #162930, #1e3138); }
.p-theme-thumb.is-system {
  background: linear-gradient(110deg, #dce6e8 0%, #eef2f0 50%, #162930 50.2%, #1d3138 100%);
}
.p-theme-mini-card {
  border-radius: 6px;
  background: rgba(255, 255, 255, 0.72);
  border: 1px solid rgba(255, 255, 255, 0.85);
}
.p-theme-thumb.is-dark .p-theme-mini-card {
  background: rgba(44, 66, 76, 0.80);
  border-color: rgba(255, 255, 255, 0.14);
}
.p-theme-thumb.is-system .p-theme-mini-card:last-child {
  background: rgba(34, 52, 60, 0.84);
  border-color: rgba(255, 255, 255, 0.16);
}
.p-theme-check {
  position: absolute;
  top: 6px;
  right: 6px;
  width: 18px;
  height: 18px;
  border-radius: 50%;
  display: grid;
  place-items: center;
  background: var(--piu-primary);
  color: var(--piu-on-primary);
  font-size: 11px;
  font-weight: 700;
  box-shadow: 0 2px 6px rgba(0, 0, 0, 0.20);
}
.p-theme-label { font-size: 13px; font-weight: 500; color: var(--ink); }

#p-overlay {
  position: absolute;
  inset: 0;
  z-index: 30;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: clamp(14px, 3vw, 24px);
  background: rgba(18, 32, 40, 0.24);
  -webkit-backdrop-filter: blur(20px) saturate(120%);
  backdrop-filter: blur(20px) saturate(120%);
  animation: p-matte-fade .2s both;
}
#p-window.is-heavy-modal #p-overlay {
  background: rgba(14, 26, 32, 0.44);
  -webkit-backdrop-filter: blur(42px) saturate(135%);
  backdrop-filter: blur(42px) saturate(135%);
}
#p-modal {
  width: min(520px, 100%);
  max-height: 100%;
  display: flex;
  flex-direction: column;
  overflow: hidden;
  border: 1px solid var(--piu-glass-edge);
  border-radius: var(--piu-radius-panel);
  background: var(--piu-surface-elevated);
  -webkit-backdrop-filter: blur(48px) saturate(140%);
  backdrop-filter: blur(48px) saturate(140%);
  box-shadow: 0 28px 72px rgba(10, 22, 28, 0.30);
  animation: p-matte-sheet .2s cubic-bezier(.22, 1, .36, 1) both;
}
#p-modal.p-modal-wide { width: min(740px, 100%); }
#p-modal.p-modal-qr { width: min(380px, 100%); }
#p-modal-content { display: flex; flex-direction: column; min-height: 0; max-height: 100%; }
.p-modal-head { display: flex; align-items: center; justify-content: space-between; gap: 15px; padding: 20px 24px 10px; flex: none; }
.p-modal-head h2 { font-size: 18px; font-weight: 600; line-height: 1.3; }
.p-modal-body { padding: 8px 24px 20px; overflow: auto; flex: 1; min-height: 0; scrollbar-width: thin; }
.p-modal-body > p { margin-bottom: 10px; }
.p-modal-group {
  padding: 14px 16px;
  border-radius: var(--piu-radius-tile);
  background: var(--piu-glass-soft);
  border: 1px solid var(--piu-glass-edge);
  margin-bottom: 12px;
}
.p-modal-group:last-child { margin-bottom: 0; }
.p-modal-group-title {
  font-size: 12px;
  font-weight: 600;
  color: var(--muted);
  letter-spacing: 0.2px;
  margin-bottom: 6px;
}
.p-about-hero {
  display: flex; align-items: center; justify-content: space-between; gap: 14px; flex-wrap: wrap;
}
.p-about-id { display: flex; align-items: center; gap: 12px; min-width: 0; }
.p-about-mark {
  display: grid; place-items: center; width: 44px; height: 44px; border-radius: 14px;
  background: var(--piu-glass); border: 1px solid var(--piu-glass-edge);
  color: var(--accent); flex: none;
}
.p-about-meta h3 { font-size: 15.5px; font-weight: 600; margin-bottom: 2px; }
.p-about-meta p { color: var(--muted); font-size: 12px; }
.p-social-grid {
  display: grid; grid-template-columns: repeat(auto-fit, minmax(190px, 1fr)); gap: 8px; margin-top: 6px;
}
#piulink-demo .p-social-card {
  display: flex; align-items: center; gap: 10px; width: 100%; padding: 10px 12px; border-radius: var(--piu-radius-control);
  background: var(--piu-glass-soft); border: 1px solid var(--piu-glass-edge); text-align: left;
}
#piulink-demo .p-social-card:hover { background: var(--piu-glass-hover); box-shadow: var(--piu-shadow-soft); }
.p-social-card-icon {
  display: grid; place-items: center; width: 30px; height: 30px; border-radius: 9px;
  background: var(--line); color: var(--accent); flex: none;
}
.p-social-card-body { flex: 1; min-width: 0; }
.p-social-card-body strong { display: block; font-size: 12.5px; font-weight: 600; }
.p-social-card-body small { display: block; color: var(--muted); font-size: 11px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.p-modal-foot { display: flex; align-items: center; justify-content: flex-end; flex-wrap: wrap; gap: 10px; padding: 14px 24px; border-top: 1px solid var(--line); background: transparent; flex: none; }

#p-context {
  position: absolute;
  z-index: 40;
  min-width: 215px;
  padding: 6px;
  border: 1px solid var(--piu-glass-edge);
  border-radius: var(--piu-radius-menu);
  background: var(--piu-surface-elevated);
  -webkit-backdrop-filter: blur(23px) saturate(110%);
  backdrop-filter: blur(23px) saturate(110%);
  box-shadow: var(--piu-shadow);
  animation: p-matte-sheet .14s both;
}
.p-menu-item { display: flex; align-items: center; gap: 10px; width: 100%; padding: 9px 11px; text-align: left; background: transparent; }
.p-menu-item:hover, .p-list-item:hover { background: var(--line); }
.p-menu-divider { height: 1px; background: var(--line); margin: 4px 0; }
.p-list-item { display: flex; align-items: center; gap: 11px; width: 100%; padding: 12px 10px; border-bottom: 1px solid var(--line); background: transparent; text-align: left; border-radius: 10px; }
.p-list-item:last-child { border-bottom: 0; }
.p-list-item > span { flex: 1; min-width: 0; }
.p-list-item small { display: block; color: var(--muted); margin-top: 2px; }

.p-app-toolbar { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; margin-bottom: 14px; }
.p-app-toolbar .p-field { flex: 1; min-width: 180px; }
.p-app-toolbar .p-tabs { margin-bottom: 0; }
.p-app-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(220px, 1fr)); gap: 10px; }
.p-app-tile {
  position: relative; display: flex; align-items: center; gap: 10px;
  padding: 10px 10px 10px 12px; border-radius: 16px;
  background: var(--piu-glass-soft); border: 1px solid var(--piu-glass-edge);
  box-shadow: var(--piu-shadow-soft);
  transition: transform .14s, background .16s, box-shadow .18s;
}
.p-app-tile:hover { background: var(--piu-glass-hover); box-shadow: var(--piu-shadow); transform: translateY(-1px); }
.p-app-launch { display: flex; align-items: center; gap: 11px; flex: 1; min-width: 0; background: transparent; text-align: left; padding: 2px 0; border-radius: 10px; }
.p-app-badge {
  width: 38px; height: 38px; border-radius: 11px; flex: none;
  display: grid; place-items: center; font-weight: 680; font-size: 14px;
  background: var(--line); color: var(--accent); border: 1px solid var(--piu-glass-edge);
}
.p-app-badge.is-desktop { background: rgba(63, 138, 104, 0.16); color: #2b6b4f; }
.p-app-badge.is-game { background: rgba(78, 99, 140, 0.16); color: #3c517a; }
.p-app-badge.is-tool { background: rgba(140, 98, 34, 0.14); color: #7c561d; }
#piulink-demo[data-piu-theme="dark"] .p-app-badge.is-desktop { color: #8ad1ae; }
#piulink-demo[data-piu-theme="dark"] .p-app-badge.is-game { color: #a7beed; }
#piulink-demo[data-piu-theme="dark"] .p-app-badge.is-tool { color: #dfbe84; }
.p-app-info { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 2px; }
.p-app-info strong { display: block; font-size: 13.5px; font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.p-app-info small { display: block; font-size: 11.5px; color: var(--muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.p-app-actions { display: flex; align-items: center; gap: 2px; flex: none; }
.p-app-arrow { color: var(--muted); opacity: 0.65; }
.p-app-tile:hover .p-app-arrow { color: var(--accent); opacity: 1; }
.p-star-btn.is-fav { color: #c2882b; }

.p-scope-switch {
  display: inline-flex; align-items: center; gap: 4px; padding: 4px; border-radius: 999px;
  background: var(--line); border: 1px solid var(--piu-glass-edge); margin-bottom: 12px;
}
#piulink-demo .p-scope-btn {
  min-height: 30px; padding: 5px 15px; border-radius: 999px; background: transparent;
  color: var(--muted); font-size: 12.5px; font-weight: 600;
}
#piulink-demo .p-scope-btn.is-active {
  background: var(--piu-surface-elevated); color: var(--ink); box-shadow: var(--piu-shadow-soft);
}
.p-port-row { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; margin-top: 8px; }
.p-port-row .p-field { width: 126px; padding: 7px 10px; }

.p-tabs { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; margin-bottom: 12px; }
.p-tab {
  padding: 6px 12px; min-height: 30px; border-radius: 999px;
  background: var(--piu-glass-soft); border: 1px solid var(--piu-glass-edge); color: var(--muted); font-size: 12px; font-weight: 500;
}
.p-tab:hover { background: var(--piu-glass-hover); color: var(--ink); }
.p-tab.is-active { background: var(--piu-primary); border-color: var(--piu-primary); color: var(--piu-on-primary); }

.p-badge {
  display: inline-flex; align-items: center; gap: 4px; padding: 2px 8px; border-radius: 999px;
  background: var(--line); color: var(--accent); font-size: 11px; font-weight: 600;
}
.p-badge.p-badge-warn { background: #b58f5024; color: #b58f50; }

.p-setting-row { display: flex; align-items: center; justify-content: space-between; gap: 15px; padding: 11px 0; border-bottom: 1px solid var(--line); }
.p-setting-row:last-child { border-bottom: 0; }
.p-setting-row small { display: block; margin-top: 2px; color: var(--muted); }
.p-setting-row select { width: auto; max-width: 58%; background: var(--piu-input-bg); border: 1px solid var(--piu-input-border); border-radius: 10px; padding: 7px 11px; color: var(--ink); }
.p-switch { appearance: none; display: inline-block; flex: none; width: 42px; height: 24px; border-radius: 999px; background: rgba(124, 146, 152, 0.36); position: relative; cursor: pointer; border: 0; transition: background .16s ease; }
.p-switch::after { content: ""; position: absolute; top: 3px; left: 3px; width: 18px; height: 18px; border-radius: 50%; background: white; box-shadow: 0 1px 3px rgba(0, 0, 0, 0.24); transition: transform .18s; }
.p-switch:checked { background: var(--piu-primary); }
.p-switch:checked::after { transform: translateX(18px); }
.p-range { width: 100%; accent-color: var(--piu-primary); }

.p-banner { display: flex; align-items: center; gap: 9px; padding: 12px; background: var(--piu-glass-soft); border-radius: 12px; margin: 10px 0; flex-wrap: wrap; }
.p-banner small { margin-left: auto; color: var(--muted); }
.p-banner.p-error { background: var(--piu-error-bg); color: var(--piu-error); }
.p-inline-actions { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; margin-top: 12px; }
.p-discovery { display: grid; justify-items: center; gap: 10px; padding: 24px 12px; text-align: center; }
.p-scan { display: grid; place-items: center; width: 70px; height: 70px; border-radius: 22px; background: var(--piu-glass-soft); color: var(--accent); }
.p-empty-state { display: grid; justify-items: center; gap: 10px; padding: 22px 12px; text-align: center; }

.p-qr-box {
  display: flex; flex-direction: column; align-items: center; gap: 10px;
  padding: 18px; background: #ffffff; color: #24343a; border-radius: 16px; border: 1px solid rgba(40, 83, 92, 0.14);
  margin: 12px 0;
}

.p-terminal {
  overflow: hidden; background: var(--piu-glass-soft); color: var(--ink);
  border: 1px solid var(--piu-glass-edge); border-radius: 14px;
}
.p-terminal-top {
  display: flex; align-items: center; justify-content: space-between;
  padding: 10px 14px; background: var(--piu-glass); color: var(--ink);
  font-weight: 600; border-bottom: 1px solid var(--line);
}
.p-terminal-top small { padding: 2px 8px; border-radius: 999px; background: var(--line); color: var(--accent); font-weight: 600; }
.p-terminal-log {
  min-height: 170px; max-height: 240px; overflow: auto; white-space: pre-wrap; word-break: break-all;
  padding: 14px; font: 12px/1.65 ui-monospace, SFMono-Regular, Consolas, monospace;
  color: var(--ink); margin: 0; user-select: text;
}
.p-terminal-form {
  display: flex; align-items: center; gap: 8px; padding: 8px 12px;
  background: var(--piu-glass); border-top: 1px solid var(--line);
}
.p-terminal-form label { color: var(--accent); font-weight: 600; font-family: ui-monospace, SFMono-Regular, Consolas, monospace; }
.p-terminal-form input {
  min-width: 0; flex: 1; background: transparent; border: 0; color: var(--ink);
  font-family: ui-monospace, SFMono-Regular, Consolas, monospace; outline: none; user-select: text;
}

.p-log-box {
  max-height: 200px; overflow: auto; white-space: pre-wrap; word-break: break-all;
  padding: 12px; border-radius: 12px; background: var(--piu-input-bg); border: 1px solid var(--piu-input-border);
  font: 11.5px/1.6 ui-monospace, SFMono-Regular, Consolas, monospace; color: var(--ink);
  user-select: text; margin: 8px 0;
}

.p-grid-2 { display: grid; grid-template-columns: 1fr 1fr; gap: 10px; }

.p-transfer-list { max-height: 240px; overflow: auto; }
.p-queue-item { display: flex; align-items: center; gap: 11px; padding: 11px 0; border-bottom: 1px solid var(--line); }
.p-queue-body { flex: 1; min-width: 0; }
.p-queue-body strong { display: block; font-size: 12.5px; overflow-wrap: anywhere; }
.p-queue-body small { display: block; color: var(--muted); margin-top: 3px; }

#p-toast {
  position: absolute;
  z-index: 60;
  bottom: 24px;
  left: 50%;
  transform: translate(-50%, 8px);
  max-width: calc(100% - 32px);
  padding: 11px 17px;
  border-radius: 13px;
  background: rgba(34, 52, 60, 0.92);
  border: 1px solid rgba(255, 255, 255, 0.22);
  -webkit-backdrop-filter: blur(16px);
  backdrop-filter: blur(16px);
  color: #f5f8f9;
  box-shadow: 0 10px 26px rgba(0, 0, 0, 0.24);
  animation: p-toast-in .18s both;
}

.p-connecting .p-device-art { opacity: .65; }
.p-spinner { animation: p-matte-spin .85s linear infinite; }

/* Solid & reduced motion overrides */
#piulink-demo.p-solid #p-window::before { background: #edf3f3; -webkit-backdrop-filter: none; backdrop-filter: none; }
#piulink-demo.p-solid[data-piu-theme="dark"] #p-window::before { background: #142228; -webkit-backdrop-filter: none; backdrop-filter: none; }
#piulink-demo.p-solid #p-overlay { background: rgba(24, 42, 52, 0.45); -webkit-backdrop-filter: none; backdrop-filter: none; }
#piulink-demo.p-solid #p-window.is-modal-open #p-home { filter: none; opacity: 0.55; transform: none; pointer-events: none; }
#piulink-demo.p-solid .p-hero-card,
#piulink-demo.p-solid .p-host-home-card,
#piulink-demo.p-solid .p-empty,
#piulink-demo.p-solid .p-device-card,
#piulink-demo.p-solid .p-device-group,
#piulink-demo.p-solid .p-modal-group { background: #f4f8f7; -webkit-backdrop-filter: none; backdrop-filter: none; }
#piulink-demo.p-solid[data-piu-theme="dark"] .p-hero-card,
#piulink-demo.p-solid[data-piu-theme="dark"] .p-host-home-card,
#piulink-demo.p-solid[data-piu-theme="dark"] .p-empty,
#piulink-demo.p-solid[data-piu-theme="dark"] .p-device-card,
#piulink-demo.p-solid[data-piu-theme="dark"] .p-device-group,
#piulink-demo.p-solid[data-piu-theme="dark"] .p-modal-group { background: #22343c; }
#piulink-demo.p-solid #p-modal, #piulink-demo.p-solid #p-context, #piulink-demo.p-solid .p-settings-popover {
  background: #f5f9f8; -webkit-backdrop-filter: none; backdrop-filter: none;
}
#piulink-demo.p-solid[data-piu-theme="dark"] #p-modal,
#piulink-demo.p-solid[data-piu-theme="dark"] #p-context,
#piulink-demo.p-solid[data-piu-theme="dark"] .p-settings-popover { background: #1c2d34; }
#piulink-demo.p-reduced-motion *, #piulink-demo.p-reduced-motion *::before, #piulink-demo.p-reduced-motion *::after {
  animation: none !important; transition: none !important;
}

@keyframes p-matte-spin { to { transform: rotate(360deg); } }
@keyframes p-matte-fade { from { opacity: 0; } to { opacity: 1; } }
@keyframes p-matte-sheet { from { opacity: 0; transform: translateY(8px) scale(.96); } to { opacity: 1; transform: translateY(0) scale(1); } }
@keyframes p-toast-in { from { opacity: 0; transform: translate(-50%, 20px); } to { opacity: 1; transform: translate(-50%, 8px); } }
"#;
