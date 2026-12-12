from pathlib import Path
import re
import shutil
import sys

source = Path(sys.argv[1]) / "entry/src/main"
port = Path(__file__).resolve().parent
ets = source / "ets"

def replace(path, old, new, count=1):
    text = path.read_text(encoding="utf-8")
    if text.count(old) != count:
        raise ValueError(f"Unexpected HarmonyOS keyboard mapping integration in {path}")
    path.write_text(text.replace(old, new), encoding="utf-8")

shutil.copyfile(port / "KeyMappingPage.ets", ets / "pages/KeyMappingPage.ets")
shutil.copyfile(port / "KeyMappings.ets", ets / "service/KeyMappings.ets")
catalog = (port.parents[1] / "packages/client-core/key-mapping/KeyCatalog.inc").read_text()
rows = re.findall(r'^PL_KEY\((\d+), (.+)\)$', catalog, re.M)
if not rows:
    raise ValueError("The shared key catalog is empty")
(ets / "service/KeyMappingCatalog.ets").write_text(
    "import { KeyOption } from './KeyMappings';\n\nexport const keyboardCatalog: KeyOption[] = [\n"
    + "".join(f"  new KeyOption({code}, {label}),\n" for code, label in rows) + "];\n", encoding="utf-8")

replace(ets / "common/PageParams.ets", "  | 'UpdatePage'", "  | 'KeyMappingPage'\n  | 'UpdatePage'")
replace(source / "resources/base/profile/route_map.json", '      "name": "UpdatePage",', '''      "name": "KeyMappingPage",
      "pageSourceFile": "src/main/ets/pages/KeyMappingPage.ets",
      "buildFunction": "KeyMappingPageBuilder"
    },
    {
      "name": "UpdatePage",''')
replace(ets / "pages/SettingsPageV2.ets", "                title: '视频分辨率',", "                title: '分辨率',")
settings_v2 = ets / "pages/SettingsPageV2.ets"
settings_text = settings_v2.read_text(encoding="utf-8")
settings_text = re.sub(
    r",\s*\{\s*title:\s*'外网视频分辨率',[\s\S]*?\n\s*\}",
    "",
    settings_text,
    count=1,
)
settings_v2.write_text(settings_text, encoding="utf-8")
replace(ets / "pages/SettingsPageV2.ets", "                title: '显示本地光标',", '''                title: '键盘按键映射',
                subtitle: '管理本地按键发送到远端的键位',
                type: 'action',
                action: () => { AppNav.push('KeyMappingPage'); }
              },
              {
                title: '显示本地光标',''')
session = ets / "service/streaming/StreamingSession.ets"
replace(session, "export class StreamingSession implements Ds5TouchpadInputSink {", """export class StreamingSession implements Ds5TouchpadInputSink {
  private keyboardMapping: KeyboardMappingSession = new KeyboardMappingSession([]);""")
session.write_text("import { KeyboardMappingSession, loadKeyMappings } from '../KeyMappings';\n" +
                   session.read_text(encoding="utf-8"), encoding="utf-8")
replace(session, "      await this.connectToServer();", """      this.keyboardMapping = new KeyboardMappingSession(await loadKeyMappings());
      if (this.userInitiatedStop) return;
      await this.connectToServer();""")
replace(session, "        this.isRunning = false;", """        this.isRunning = false;
        this.keyboardMapping?.clearHeld();""")
replace(session, "  sendKeyboardInput(keyCode: number, keyAction: number, modifiers: number = 0): void {", """  sendMappedKeyboardInput(keyCode: number, keyAction: number, modifiers: number = 0): void {
    if (!this.isRunning) return;
    const event = this.keyboardMapping.translate(keyCode, keyAction === KEY_ACTION_DOWN, modifiers);
    if (event.send) this.sendKeyboardInput(event.key, keyAction, event.modifiers);
  }

  sendKeyboardInput(keyCode: number, keyAction: number, modifiers: number = 0): void {""")
replace(ets / "service/streaming/StreamInputHandler.ets", "session.sendKeyboardInput(vkCode,",
        "session.sendMappedKeyboardInput(vkCode,", 6)

# The upstream Node harness strips ArkTS imports. Load the real mapping class with empty test preferences.
helper = source.parents[2] / "scripts/test-helpers/load-arkts.cjs"
replace(helper, "(?:class|interface|const|function|type|enum)", "(?:class|interface|const|(?:async\\s+)?function|type|enum)")
replace(helper, "  const context = vm.createContext({", """  const mappingBindings = relativePath.endsWith('/StreamingSession.ets')
    ? loadArkTsModule('entry/src/main/ets/service/KeyMappings.ets', {
        PreferencesUtil: { get: async (_key, fallback) => fallback }
      }, ['KeyboardMappingSession', 'loadKeyMappings'])
    : {};
  const context = vm.createContext({
    ...mappingBindings,""")
