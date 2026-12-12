"""Copy the checked-out Android Matte page into the generated iOS Xcode app."""
import re
import subprocess
import sys
from pathlib import Path

CANONICAL = Path("piulink-android/app/src/main/assets/matte_ui/index.html")
RESOURCE = "PiuLinkMatte.html"


def apply_glass_preview(html: str) -> str:
    # Keep Android's multi-device home cards, route tags, and pairing/action subtitles
    # intact; only adapt discovery, settings, input guards, and app-search focus for iOS.
    topbar = '          <div class="p-topbar-actions">\n'
    html = html.replace(topbar, topbar + '''            <button class="p-top-new p-lan-discover" type="button" aria-label="局域网发现" onclick="startIOSDiscovery()">
              局域网
            </button>
''', 1)

    new_connection_start = html.index("  if (state.modal === 'new_conn') {")
    new_connection_end = html.index("  if (state.modal === 'discovering') {", new_connection_start)
    new_connection = html[new_connection_start:new_connection_end]
    new_connection = new_connection.replace(
        "openModal('discovering'); if(native()) native().refreshDiscovery();",
        "startIOSDiscovery()"
    )
    html = html[:new_connection_start] + new_connection + html[new_connection_end:]

    discovery_end = html.index("  if (state.modal === 'pairing') {", new_connection_start)
    discovery_start = html.index("  if (state.modal === 'discovering') {", new_connection_start)
    html = html[:discovery_start] + '''  if (state.modal === 'discovering') {
    const online = state.devices.filter(device => device.online);
    const summary = iosDiscovery.scanning ? '正在查找局域网电脑…' :
      online.length ? `找到 ${online.length} 台在线电脑` : '未发现可用电脑';
    modal.innerHTML = `
      <div class="p-modal-head">
        <h2>局域网发现</h2>
        <button class="p-icon-button" aria-label="关闭" type="button" onclick="closeModal()">${ico('x', 19)}</button>
      </div>
      <div class="p-modal-body">
        <div class="p-banner" role="status" aria-live="polite">${ico(iosDiscovery.scanning ? 'loader' : online.length ? 'check' : 'alert', 17, iosDiscovery.scanning ? 'p-spinner' : '')}<span>${summary}</span></div>
        ${online.length ? `<div class="p-modal-group">${online.map(device => {
          const status = statusMeta(device);
          const route = cleanRoute(device.activeAddress);
          const sub = route ? `${status.text} · ${route}` : status.text;
          return `<button class="p-list-item" type="button" onclick="choosePreviewDevice(${iosMatteArg(device.uuid)})">
            ${ico('monitor', 19)}<span><strong>${esc(device.remark || device.name || '未命名电脑')}</strong><small>${esc(sub)}</small></span>${ico('chevronRight', 17)}
          </button>`;
        }).join('')}</div>` : iosDiscovery.scanning ? '' : '<p class="p-note">请确认已允许本地网络访问，且手机和电脑连接到同一局域网。</p>'}
      </div>
      <div class="p-modal-foot">
        ${iosDiscovery.fromNew ? `<button class="p-btn p-secondary" type="button" onclick="openModal('new_conn')">返回</button>` : ''}
        <button class="p-btn p-secondary" type="button" onclick="startIOSDiscovery()" ${iosDiscovery.scanning ? 'disabled' : ''}>重新扫描</button>
      </div>`;
    return;
  }

''' + html[discovery_end:]
    html = html.replace("function selectAndConnect(uuid) {", """function choosePreviewDevice(uuid) {
  state.selectedUuid = uuid;
  if (native()) native().selectHost(uuid);
  closeModal();
  renderHome();
}

function selectAndConnect(uuid) {""")
    html = html.replace("function openModal(kind) {", '''const iosDiscovery = {scanning: false, fromNew: false, timer: null};

function startIOSDiscovery() {
  if (state.connectingUuid || (iosDiscovery.scanning && state.modal === 'discovering')) return;
  if (state.modal !== 'discovering') iosDiscovery.fromNew = state.modal === 'new_conn';
  clearTimeout(iosDiscovery.timer);
  iosDiscovery.scanning = true;
  openModal('discovering');
  native()?.refreshDiscovery();
  // Bonjour's background browse repeats every five seconds; leave time for its responses.
  iosDiscovery.timer = setTimeout(() => {
    iosDiscovery.scanning = false;
    if (state.modal === 'discovering') renderModal();
  }, 8000);
}

function openModal(kind) {''', 1)
    # iOS does not expose a global custom default HTTP port preference; omit the Android-only port block.
    port_start = html.find('        <div class="p-divider-label">高级网络端口')
    port_end = html.find('        <div class="p-divider-label">更多原生工具与设置</div>')
    if port_start >= 0 and port_end > port_start:
        html = html[:port_start] + html[port_end:]
    password_start = html.index("function submitAccessPassword()")
    password_end = html.index("function requestOwnerApproval()", password_start)
    password = html[password_start:password_end]
    password = password.replace("  state.pairing.busy = true;", """  if (!pwd) {
    state.pairing.error = '请输入安全密码';
    renderModal();
    document.getElementById('access-pwd-input')?.focus();
    return;
  }
  state.pairing.busy = true;""")
    html = html[:password_start] + password + html[password_end:]
    html = html.replace('id="access-pwd-input" type="password"',
                        'id="access-pwd-input" type="password" maxlength="2048"')
    form_start = html.index("function submitNewConn()")
    form_end = html.index("function openAppsModal(", form_start)
    form = html[form_start:form_end].replace("  closeModal();\n  if (native()) native().addManual(val);", """  if (val.length > 2048) {
    state.addressError = '地址或邀请链接过长';
    renderModal();
    return;
  }
  if (native()) native().addManual(val);""")
    html = html[:form_start] + form + html[form_end:]
    html = html.replace('id="new-conn-input" class="p-field"',
        'id="new-conn-input" class="p-field" inputmode="url" autocapitalize="none" autocomplete="off" autocorrect="off" spellcheck="false" maxlength="2048"')

    # Canonical Matte UI already renders #matte-app-results via matteAppResults() /
    # updateMatteAppResults() without re-rendering the search input or showing a native app grid page.
    html = html.replace("    const mbps = Math.max(1, Math.round(s.bitrateKbps / 1000));", """    const mbps = Math.max(1, Math.round(s.bitrateKbps / 1000));
    const resolutions = ['1280x720','1920x1080','2560x1440','3840x2160'];
    const frameRates = ['30','60','90','120'].filter(rate => Number(rate) <= (s.maxFps || 120));
    if (s.resolution && !resolutions.includes(s.resolution)) resolutions.unshift(s.resolution);
    if (s.fps && !frameRates.includes(s.fps)) frameRates.unshift(s.fps);""")
    html = html.replace("['1280x720','1920x1080','2560x1440','3840x2160'].map(v =>", "resolutions.map(v =>")
    html = html.replace("['30','60','90','120'].map(v =>", "frameRates.map(v =>")
    html = html.replace("function openAppsModal(uuid) {", """let matteAppsSequence = 0;
function openAppsModal(uuid) {
  const request = window.plBridgeInstance + '-' + ++matteAppsSequence;""")
    html = html.replace("search: '', uuid };", "search: '', uuid, request };")
    html = html.replace("if (native() && native().loadApps) native().loadApps(uuid);",
                        "if (native() && native().loadApps) native().loadApps(uuid, request);")
    html = html.replace("if (res.uuid && res.uuid !== state.apps.uuid) return;",
                        "if (res.uuid !== state.apps.uuid || (state.apps.request && res.request && res.request !== state.apps.request)) return;")
    html = html.replace("function triggerScanQr() {\n  closeModal();", "function triggerScanQr() {")
    preview_style = """
#piulink-app .p-top-new { width: 40px; padding: 0; justify-content: center; }
#piulink-app .p-lan-discover { width: auto; min-height: 38px; padding: 0 9px; white-space: nowrap; }
#piulink-app .p-glass-other-devices { margin-top: 12px; border: 1px solid rgba(255, 255, 255, .64); background: rgba(255, 255, 255, .32); }
#piulink-app .p-other-count { flex: none; color: var(--muted); }
#piulink-app .p-hero h1 { margin-bottom: 0; }
#piulink-app .p-hero-sub { margin-block: 5px 0; }
#piulink-app .p-hero-text { min-width: 0; }
#piulink-app .p-device-art[aria-hidden="true"] { cursor: default; }
"""
    return html.replace("</style>", preview_style + "</style>", 1)



def add_matte_resource(repo: Path, checkout: Path, app_store: bool = False) -> None:
    source = repo / CANONICAL
    if source.is_file():
        html = source.read_text(encoding="utf-8")
    else:
        # The Apple-only sparse checkout omits Android's file from the worktree.
        html = subprocess.check_output(
            ["git", "-C", str(repo), "show", f"HEAD:{CANONICAL.as_posix()}"]
        ).decode("utf-8")
    html = apply_glass_preview(html)
    if app_store:
        html, removed = re.subn(
            r'\s*<button\b[^>]*openUpdates\(\)[^>]*>.*?</button>',
            "",
            html,
            flags=re.DOTALL,
        )
        if removed == 0:
            raise ValueError("Could not locate in-app update button in Matte UI for App Store build")
    # Android interpolates untrusted device/app fields into inline event handlers.
    # Keep their labels unchanged while protecting the JavaScript string boundary.
    helper = r"""function iosMatteArg(s) {
  return esc(JSON.stringify(String(s || '')).replace(/'/g, '\u0027'));
}
"""
    anchor = "function native()"
    if html.count(anchor) != 1:
        raise ValueError("Could not identify the Matte bridge anchor")
    html = html.replace(anchor, helper + "\n" + anchor)
    html = html.replace('          <button class="p-list-item" type="button" onclick="modalAction(${iosMatteArg(d.uuid)}, \'apps\')">', '          <button class="p-list-item" type="button" data-act="open-apps"')
    # Android now uses data-act delegation cleanly without inline handler interpolation;
    # keep helper guard for any inline string interpolation if reintroduced later.
    pattern = r"'\${esc\((.*?)\)}'"
    html, _ = re.subn(pattern, rf"${{iosMatteArg(\1)}}", html)
    # Compact icon buttons need their own labels for VoiceOver and keyboard navigation.
    if 'class="p-top-new" type="button"' in html:
        html = html.replace('class="p-top-new" type="button"', 'class="p-top-new" aria-label="新连接" type="button"')
    html = html.replace('class="p-icon-button" type="button" onclick="closeModal()"',
                        'class="p-icon-button" aria-label="关闭" type="button" onclick="closeModal()"')
    (checkout / "Limelight" / RESOURCE).write_text(html, encoding="utf-8")
    project = checkout / "Moonlight.xcodeproj" / "project.pbxproj"
    content = project.read_text()
    if RESOURCE in content:
        return
    content = content.replace("/* Begin PBXBuildFile section */", """/* Begin PBXBuildFile section */
        504C4D415454450000000001 /* PiuLinkMatte.html in Resources */ = {isa = PBXBuildFile; fileRef = 504C4D415454450000000002 /* PiuLinkMatte.html */; };""")
    content = content.replace("/* Begin PBXFileReference section */", """/* Begin PBXFileReference section */
        504C4D415454450000000002 /* PiuLinkMatte.html */ = {isa = PBXFileReference; lastKnownFileType = text.html; path = Limelight/PiuLinkMatte.html; sourceTree = SOURCE_ROOT; };""")
    resource_anchor = "FB290E7919B37D81004C83CF /* iPad.storyboard in Resources */,"
    if content.count(resource_anchor) != 1:
        raise ValueError("Could not identify the iOS resources phase")
    content = content.replace(resource_anchor, resource_anchor + "\n\t\t\t\t504C4D415454450000000001 /* PiuLinkMatte.html in Resources */,")
    project.write_text(content)


if __name__ == "__main__":
    app_store = "--app-store" in sys.argv[2:]
    add_matte_resource(Path(__file__).resolve().parents[2], Path(sys.argv[1]).resolve(), app_store=app_store)
