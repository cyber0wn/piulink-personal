from pathlib import Path
import argparse
import shutil

HERE = Path(__file__).resolve().parent

def insert(path, anchor, contents):
    data = path.read_bytes()
    eol = b"\r\n" if b"\r\n" in data else b"\n"
    anchor = anchor.encode().replace(b"\n", eol)
    contents = contents.encode().replace(b"\n", eol)
    if contents in data:
        return
    if data.count(anchor) != 1:
        raise ValueError(f"Unexpected key mapping integration point in {path}")
    path.write_bytes(data.replace(anchor, contents))

def prepare(root, windows_keypad=False):
    app = root / "app"
    target = app / "key-mapping"
    target.mkdir(exist_ok=True)
    for name in ("KeyMapping.h", "KeyCatalog.inc", "KeyMappingEditor.h", "KeyMappingEditor.cpp", "KeyMappingEditor.qml"):
        shutil.copyfile(HERE / name, target / name)
    (target / "editor.qrc").write_text('<RCC><qresource prefix="/piulink/key-mapping"><file>KeyMappingEditor.qml</file></qresource></RCC>\n')
    pro = app / "app.pro"
    insert(pro, "QT += core quick network quickcontrols2 svg", """QT += core quick network quickcontrols2 svg
HEADERS += key-mapping/KeyMappingEditor.h
SOURCES += key-mapping/KeyMappingEditor.cpp
RESOURCES += key-mapping/editor.qrc""")
    main = app / "main.cpp"
    insert(main, "#include <QGuiApplication>", '#include <QGuiApplication>\n#include "key-mapping/KeyMappingEditor.h"')
    insert(main, "    QGuiApplication app(argc, argv);", """    QGuiApplication app(argc, argv);
    if (app.arguments().value(1) == QStringLiteral("--piulink-key-mappings"))
        return plOpenKeyMappingEditor(app);""")
    header = app / "streaming/input/input.h"
    insert(header, "class SdlInputHandler\n", '#include "key-mapping/KeyMapping.h"\n\nclass SdlInputHandler\n')
    legacy = b"QSet<short> m_KeysDown;" in header.read_bytes()
    if windows_keypad and not legacy:
        raise ValueError("The pinned Windows keypad integration expects the short key-state set")
    key_state = "    QSet<short> m_KeysDown;" if legacy else "    QSet<uint32_t> m_KeysDown;"
    insert(header, key_state, key_state + """
    PLKeyMapping m_PiuLinkMapping{};
    bool m_PiuLinkMappingLoaded = false;""")
    source = app / "streaming/input/keyboard.cpp"
    insert(source, '#include "streaming/session.h"', '#include "streaming/session.h"\n#include "key-mapping/KeyMappingEditor.h"')
    input_flags = "0" if legacy else "flags"
    mapped_key = "short(mapped.key)" if legacy else "short(0x8000 | mapped.key)"
    mapped_flags = "" if legacy else "    flags = char(mapped.flags);\n"
    mapped_modifiers = "char(mapped.modifiers & 0x0F)" if legacy else "char(mapped.modifiers)"
    keypad_state = "" if not windows_keypad else """    if (pl_keypad_character(uint8_t(keyCode)) &&
            (event->state == SDL_PRESSED
                ? (event->keysym.mod & KMOD_NUM) && !(event->keysym.mod & KMOD_SHIFT)
                : m_KeysDown.contains(short(keyCode | PL_KEYPAD_CHARACTER_HELD)))) {
        keyCode |= PL_KEYPAD_CHARACTER_HELD;
    }
"""
    insert(source, "    // Track the key state so we always know which keys are down", f"""    if (!m_PiuLinkMappingLoaded) {{
        m_PiuLinkMapping = plLoadKeyMapping();
        m_PiuLinkMappingLoaded = true;
    }}
    const auto mapped = pl_key_mapping_event(&m_PiuLinkMapping, uint8_t(keyCode),
                                              event->state == SDL_PRESSED, modifiers, {input_flags});
    if (!mapped.send) return;
    keyCode = {mapped_key};
    modifiers = {mapped_modifiers};
{mapped_flags}{keypad_state}
    // Track the key state so we always know which keys are down""")
    cleanup = source.with_name("input.cpp") if legacy else source
    insert(cleanup, "void SdlInputHandler::raiseAllKeys()\n{", """void SdlInputHandler::raiseAllKeys()
{
    pl_key_mapping_clear_keys(&m_PiuLinkMapping);""")
    if windows_keypad:
        insert(source, "LiSendKeyboardEvent(0x8000 | keyCode,", "LiSendKeyboardEvent2(0x8000 | (keyCode & 0xff),")
        insert(source, "                        modifiers);", """                        modifiers,
                        (keyCode & PL_KEYPAD_CHARACTER_HELD) ? PL_KEYPAD_CHARACTER_FLAG : 0);""")
        insert(cleanup, "LiSendKeyboardEvent(keyDown, KEY_ACTION_UP, 0);",
               """LiSendKeyboardEvent2(0x8000 | (keyDown & 0xff), KEY_ACTION_UP, 0,
                             (keyDown & PL_KEYPAD_CHARACTER_HELD) ? PL_KEYPAD_CHARACTER_FLAG : 0);""")
    elif legacy:
        insert(cleanup, "LiSendKeyboardEvent(keyDown, KEY_ACTION_UP, 0);",
               "LiSendKeyboardEvent(0x8000 | keyDown, KEY_ACTION_UP, 0);")

if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("source", type=Path)
    parser.add_argument("--windows-keypad", action="store_true")
    args = parser.parse_args()
    prepare(args.source, args.windows_keypad)
