"""Build a universal PiuLink streaming process for the macOS app bundle."""
import argparse
import json
import os
import plistlib
from pathlib import Path
import re
import shutil
import subprocess
import sys

from mac_app_icon import build_app_icon

ROOT = Path(__file__).resolve().parents[3]
CORE = ROOT / "engines/rust/integration/portable"
INSTALLERS = Path(__file__).resolve().parent


def run(*args, cwd=None, env=None):
    subprocess.run(args, cwd=cwd, env=env, check=True)


def brand_engine(source):
    app = source / "app"
    project = app / "app.pro"
    text = project.read_text()
    if text.count("    TARGET = Moonlight") != 1:
        raise ValueError("Unexpected macOS qmake target")
    project.write_text(text.replace("    TARGET = Moonlight", "    TARGET = PiuLinkStream"))
    plist = app / "Info.plist"
    with plist.open("rb") as f:
        info = plistlib.load(f)
    info.update(CFBundleExecutable="PiuLinkStream", CFBundleDisplayName="PiuLink",
                CFBundleName="PiuLink", CFBundleIdentifier="labs.atipiu.piulink.mac.stream",
                NSLocalNetworkUsageDescription="PiuLink connects to your streaming host on the local network.")
    with plist.open("wb") as f:
        plistlib.dump(info, f)
    build_app_icon(app / "moonlight.icns")
    # Keep QSettings identifiers compatible with existing client credentials.
    main = app / "main.cpp"
    anchor = "QGuiApplication app(argc, argv);"
    content = main.read_text()
    if content.count(anchor) != 1 or content.count('app.setWindowIcon(QIcon(":/res/moonlight.svg"));') != 1:
        raise ValueError("Unexpected Qt window initialization")
    main.write_text(content.replace(anchor, anchor + '\n    app.setApplicationDisplayName("PiuLink");')
        .replace('app.setWindowIcon(QIcon(":/res/moonlight.svg"));',
                 'app.setWindowIcon(QIcon(QCoreApplication::applicationDirPath() + "/../Resources/moonlight.icns"));'))
    session = app / "streaming/session.cpp"
    session.write_text(session.read_text().replace(' + " - Moonlight"', ' + " - PiuLink"'))


def compile_receiver(source, build, out):
    build.mkdir()
    qmake_options = ["QMAKE_APPLE_DEVICE_ARCHS=x86_64 arm64"]
    make_env = None
    if sdk := os.environ.get("SDKROOT"):
        sdk_path = subprocess.check_output(["xcrun", "--sdk", sdk, "--show-sdk-path"], text=True).strip()
        sdk_version = subprocess.check_output(["xcrun", "--sdk", sdk, "--show-sdk-version"], text=True).strip()
        qmake_options.extend((f"QMAKE_MAC_SDK.macosx.Path={sdk_path}",
                              f"QMAKE_MAC_SDK.macosx.SDKVersion={sdk_version}"))
        # Qt compares against xcrun's default SDK even when qmake was explicitly given another.
        make_env = dict(os.environ, QT_MAC_SDK_NO_VERSION_CHECK="1")
    run("qmake", source / "moonlight-qt.pro", *qmake_options, cwd=build)
    run("make", "-j4", "release", cwd=build, env=make_env)
    app = build / "app/PiuLinkStream.app"
    # Check both slices of the actual process before shipping its dependencies.
    binary = app / "Contents/MacOS/PiuLinkStream"
    for arch in ("x86_64", "arm64"):
        run("xcrun", "lipo", binary, "-verify_arch", arch)
        symbols = subprocess.check_output(["xcrun", "nm", "-arch", arch, "-gU", binary], text=True)
        if not all(name in symbols.split() for name in ("_pl_video_recover", "_pl_rtsp_parse", "_pl_block_readiness", "_pl_audio_recover", "_pl_frame_stage", "_pl_nal_fragment_policy", "_pl_client_engine_start", "_pl_client_engine_request_idr")):
            raise RuntimeError(f"Rust media symbols missing from {arch} client")
    run("macdeployqt", app, "-qmldir=" + str(source / "app"), "-appstore-compliant")
    # The deployed receiver must resolve Qt from its bundle, even on a machine
    # that happens to have the build SDK at the original absolute path.
    qt_libs = Path(subprocess.check_output(["qmake", "-query", "QT_INSTALL_LIBS"], text=True).strip()).resolve()
    commands = subprocess.check_output(["xcrun", "otool", "-l", binary], text=True)
    rpaths = re.findall(r"^\s*cmd LC_RPATH\s*\n\s*cmdsize \d+\s*\n\s*path (.+?) \(offset \d+\)$", commands, re.MULTILINE)
    for rpath in dict.fromkeys(rpaths):
        if rpath.startswith("/") and Path(rpath).resolve() == qt_libs:
            run("xcrun", "install_name_tool", "-delete_rpath", rpath, binary)
    # The offscreen platform is used only by the isolated loopback fixture.
    qt_plugins = Path(subprocess.check_output(["qmake", "-query", "QT_INSTALL_PLUGINS"], text=True).strip())
    offscreen = app / "Contents/PlugIns/platforms/libqoffscreen.dylib"
    shutil.copy2(qt_plugins / "platforms/libqoffscreen.dylib", offscreen)
    run("xcrun", "install_name_tool", "-rpath", "@loader_path/../../lib", "@loader_path/../../Frameworks", offscreen)
    for arch in ("x86_64", "arm64"):
        run("xcrun", "lipo", binary, "-verify_arch", arch)
        run("xcrun", "lipo", offscreen, "-verify_arch", arch)
    run("codesign", "--force", "--deep", "--sign", "-", app)
    run("ditto", app, out / "PiuLinkStream.app")


def replace_once(path, old, new):
    text = path.read_text()
    if text.count(old) != 1:
        raise ValueError(f"Missing expected Qt receiver source in {path}: {old}")
    path.write_text(text.replace(old, new))


def route_client_calls(path, methods):
    text = path.read_text()
    for method in methods:
        text, count = re.subn(rf"\bLi{method}\(", f"piulink{method}(", text)
        if not count:
            raise ValueError(f"Missing Li{method} in Qt receiver source {path}")
    path.write_text(text)


def integrate_client_engine_input(source):
    inputs = source / "app/streaming/input"
    route_client_calls(inputs / "abstouch.cpp", ("GetHostFeatureFlags", "SendTouchEvent", "SendPenEvent"))
    route_client_calls(inputs / "gamepad.cpp", ("SendControllerArrivalEvent", "SendControllerBatteryEvent",
                                               "SendControllerMotionEvent", "SendControllerTouchEvent"))


def integrate_client_engine_route(source):
    session = source / "app/streaming/session.cpp"
    replace_once(session, "    QString rtspSessionUrl;\n\n    try {\n        NvHTTP http(m_Computer);",
                 "    QString rtspSessionUrl;\n"
                 "    QByteArray authenticatedRustAddress;\n"
                 "    uint16_t rustHttpPort = 0;\n"
                 "    uint16_t rustHttpsPort = 0;\n\n"
                 "    try {\n"
                 "        NvHTTP http(m_Computer);\n"
                 "        if (!piulinkHeadlessLoopback() &&\n"
                 "            piulinkAuthenticateSharedRustHost(http, m_Computer->appVersion,\n"
                 "                                              &m_StreamConfig, &m_VideoCallbacks)) {\n"
                 "            authenticatedRustAddress = http.address().address().toLatin1();\n"
                 "            rustHttpPort = http.httpPort();\n"
                 "            rustHttpsPort = http.httpsPort();\n"
                 "        }")
    replace_once(session, "    SERVER_INFORMATION hostInfo;", "    SERVER_INFORMATION hostInfo = {};")
    replace_once(session, "    int err = piulinkStartConnection(&hostInfo, &m_StreamConfig, &k_ConnCallbacks,\n"
                 "                                     &m_VideoCallbacks, &m_AudioCallbacks,\n"
                 "                                     arInitRustPcm, arPlayRustPcm);",
                 "    const bool verifiedRustRoute = piulinkHeadlessLoopback() ||\n"
                 "        (!authenticatedRustAddress.isEmpty() && authenticatedRustAddress == hostnameStr &&\n"
                 "         piulinkVerifiedSharedRustRoute(&hostInfo, rustHttpPort, rustHttpsPort));\n"
                 "    int err = piulinkStartConnection(&hostInfo, &m_StreamConfig, &k_ConnCallbacks,\n"
                 "                                     &m_VideoCallbacks, &m_AudioCallbacks,\n"
                 "                                     arInitRustPcm, arPlayRustPcm, verifiedRustRoute);")


def integrate_client_engine(source):
    app = source / "app"
    streaming = app / "streaming"
    header = "receiver-client-engine.h"
    for name in (header, "receiver-client-engine.cpp", "MacStreamBar.mm"):
        shutil.copy2(INSTALLERS / name, streaming / name)
    shutil.copy2(CORE / "piulink_portable.h", streaming)
    shutil.copy2(CORE / "piulink_client_stream_bar.h", streaming)

    with (app / "app.pro").open("a") as project:
        project.write("\nmacx: SOURCES += streaming/receiver-client-engine.cpp\n")
        project.write("macx: OBJECTIVE_SOURCES += streaming/MacStreamBar.mm\n")
        project.write("macx: LIBS += -framework Cocoa -framework AppKit -framework QuartzCore\n")
    session = streaming / "session.cpp"
    replace_once(session, "int err = LiStartConnection(&hostInfo, &m_StreamConfig, &k_ConnCallbacks,\n"
                 "                                &m_VideoCallbacks, &m_AudioCallbacks,\n"
                 "                                NULL, 0, NULL, 0);",
                 "int err = piulinkStartConnection(&hostInfo, &m_StreamConfig, &k_ConnCallbacks,\n"
                 "                                     &m_VideoCallbacks, &m_AudioCallbacks,\n"
                 "                                     arInitRustPcm, arPlayRustPcm);")
    integrate_client_engine_route(source)
    replace_once(streaming / "session.h", "    static\n    int arInit(int audioConfiguration,",
                 "    static int arInitRustPcm(int sampleRate, int samplesPerFrame);\n"
                 "    static void arPlayRustPcm(const int16_t* data, size_t samples);\n\n"
                 "    static\n    int arInit(int audioConfiguration,")
    with (streaming / "audio/audio.cpp").open("a") as audio:
        audio.write("\n" + (INSTALLERS / "receiver-client-engine-audio.inc").read_text())

    routes = {
        "session.cpp": ("StopConnection", "RequestIdrFrame"),
        "video/ffmpeg.cpp": ("WaitForNextVideoFrame", "PollNextVideoFrame", "CompleteVideoFrame",
                             "WakeWaitForVideoFrame", "RequestIdrFrame", "GetEstimatedRttInfo",
                             "SendMouseMoveEvent"),
        "input/abstouch.cpp": ("SendMousePositionEvent", "SendMouseButtonEvent"),
        "input/reltouch.cpp": ("SendMouseMoveEvent", "SendMouseButtonEvent"),
        "input/keyboard.cpp": ("SendKeyboardEvent", "SendUtf8TextEvent", "SendPiuLinkControl"),
        "input/input.cpp": ("SendKeyboardEvent", "SendPiuLinkControl"),
        "input/mouse.cpp": ("SendMousePositionEvent", "SendMouseMoveEvent", "SendMouseButtonEvent",
                            "SendScrollEvent", "SendHScrollEvent", "SendHighResScrollEvent",
                            "SendHighResHScrollEvent"),
        "input/gamepad.cpp": ("SendMultiControllerEvent", "SendMouseMoveEvent", "SendMouseButtonEvent",
                              "SendScrollEvent", "SendHScrollEvent"),
    }
    for name, methods in routes.items():
        path = streaming / name
        route_client_calls(path, methods)
        relative_header = "../" + header if "/" in name else header
        path.write_text(f'#include "{relative_header}"\n' + path.read_text())
    integrate_client_engine_input(source)
    integrate_mac_native_ui(source)


def integrate_mac_native_ui(source):
    app = source / "app"
    streaming = app / "streaming"

    replace_once(app / "main.cpp",
                 '#include "streaming/session.h"\n#include "streaming/video/decoder.h"',
                 '#include "streaming/session.h"\n#include "streaming/receiver-client-engine.h"\n#include "streaming/video/decoder.h"')
    replace_once(app / "main.cpp",
                 "    // Create the identity manager on the main thread\n"
                 "    IdentityManager::get();\n"
                 "    if (s_HeadlessLoopback) return runHeadlessLoopback(app, commandLineParserResult);",
                 "    // Create the identity manager on the main thread\n"
                 "    IdentityManager::get();\n"
                 "    if (s_HeadlessLoopback) return runHeadlessLoopback(app, commandLineParserResult);\n\n"
                 "#ifdef Q_OS_DARWIN\n"
                 "    if (commandLineParserResult == GlobalCommandLineParser::StreamRequested) {\n"
                 "        StreamingPreferences* preferences = StreamingPreferences::get();\n"
                 "        StreamCommandLineParser streamParser;\n"
                 "        streamParser.parse(app.arguments(), preferences);\n"
                 "        return piulinkMacRunNativeStreamCli(app, streamParser.getHost(), streamParser.getAppName(), preferences);\n"
                 "    }\n"
                 "    if (commandLineParserResult == GlobalCommandLineParser::PairRequested && qgetenv(\"PIULINK_QT_HEADLESS\") == \"1\") {\n"
                 "        PairCommandLineParser pairParser;\n"
                 "        pairParser.parse(app.arguments());\n"
                 "        ComputerManager* manager = new ComputerManager(StreamingPreferences::get());\n"
                 "        auto* launcher = new CliPair::Launcher(pairParser.getHost(), pairParser.getPredefinedPin(), &app);\n"
                 "        QObject::connect(launcher, &CliPair::Launcher::failed, &app, [&app](const QString& reason) {\n"
                 "            qCritical().noquote() << reason;\n"
                 "            app.exit(1);\n"
                 "        });\n"
                 "        QObject::connect(launcher, &CliPair::Launcher::success, &app, &QCoreApplication::quit);\n"
                 "        QTimer::singleShot(0, launcher, [launcher, manager]() { launcher->execute(manager); });\n"
                 "        int pairErr = app.exec();\n"
                 "        QThreadPool::globalInstance()->waitForDone(30000);\n"
                 "        delete manager;\n"
                 "        return pairErr;\n"
                 "    }\n"
                 "#endif")

    replace_once(streaming / "session.h",
                 "    static Session* get()\n    {\n        return s_ActiveSession;\n    }",
                 "    static Session* get()\n    {\n        return s_ActiveSession;\n    }\n\n"
                 "    void setAudioMuted(bool muted)\n    {\n        m_AudioMuted = muted;\n    }\n\n"
                 "    bool isAudioMuted() const\n    {\n        return m_AudioMuted;\n    }\n\n"
                 "    void setLocalCursorVisible(bool visible);")

    session_cpp = streaming / "session.cpp"
    session_text = session_cpp.read_text()
    old_geom = "    int x, y, width, height;\n    getWindowDimensions(x, y, width, height);"
    new_geom = (old_geom + "\n#ifdef Q_OS_DARWIN\n"
                "    piulinkMacPrepareInitialWindowGeometry(x, y, width, height, m_IsFullScreen);\n"
                "#endif")
    if session_text.count(old_geom) != 2:
        raise ValueError("Missing expected getWindowDimensions call sites in session.cpp")
    session_cpp.write_text(session_text.replace(old_geom, new_geom))

    replace_once(session_cpp,
                 "    // Toggle the stats overlay if requested by the user\n"
                 "    m_OverlayManager.setOverlayState(Overlay::OverlayDebug, m_Preferences->showPerformanceOverlay);\n\n"
                 "    // Hijack this thread to be the SDL main thread. We have to do this\n"
                 "    // because we want to suspend all Qt processing until the stream is over.\n"
                 "    SDL_Event event;\n"
                 "    for (;;) {\n"
                 "#if SDL_VERSION_ATLEAST(2, 0, 18) && !defined(STEAM_LINK)\n"
                 "        // SDL 2.0.18 has a proper wait event implementation that uses platform\n"
                 "        // support to block on events rather than polling on Windows, macOS, X11,\n"
                 "        // and Wayland. It will fall back to 1 ms polling if a joystick is\n"
                 "        // connected, so we don't use it for STEAM_LINK to ensure we only poll\n"
                 "        // every 10 ms.\n"
                 "        //\n"
                 "        // NB: This behavior was introduced in SDL 2.0.16, but had a few critical\n"
                 "        // issues that could cause indefinite timeouts, delayed joystick detection,\n"
                 "        // and other problems.\n"
                 "        if (!SDL_WaitEventTimeout(&event, 1000)) {\n"
                 "            presence.runCallbacks();\n"
                 "            continue;\n"
                 "        }",
                 "    // Toggle the stats overlay if requested by the user\n"
                 "#ifdef Q_OS_DARWIN\n"
                 "    m_OverlayManager.setOverlayState(Overlay::OverlayDebug, false);\n"
                 "    {\n"
                 "        const QByteArray hostUtf8 = m_Computer->name.toUtf8();\n"
                 "        const QByteArray appUtf8 = m_App.name.toUtf8();\n"
                 "        piulinkMacAttachStreamWindow(m_Window, hostUtf8.constData(), appUtf8.constData(),\n"
                 "                                     m_Preferences->showPerformanceOverlay, m_IsFullScreen);\n"
                 "    }\n"
                 "#else\n"
                 "    m_OverlayManager.setOverlayState(Overlay::OverlayDebug, m_Preferences->showPerformanceOverlay);\n"
                 "#endif\n\n"
                 "    // Hijack this thread to be the SDL main thread. We have to do this\n"
                 "    // because we want to suspend all Qt processing until the stream is over.\n"
                 "    SDL_Event event;\n"
                 "    for (;;) {\n"
                 "#ifdef Q_OS_DARWIN\n"
                 "        piulinkMacStreamPumpMainThread(m_Window);\n"
                 "#endif\n"
                 "#if SDL_VERSION_ATLEAST(2, 0, 18) && !defined(STEAM_LINK)\n"
                 "        if (!SDL_WaitEventTimeout(&event, 100)) {\n"
                 "            presence.runCallbacks();\n"
                 "            continue;\n"
                 "        }")
    replace_once(session_cpp,
                 "        case SDL_MOUSEMOTION:\n            m_InputHandler->handleMouseMotionEvent(&event.motion);\n            break;",
                 "        case SDL_MOUSEMOTION:\n#ifdef Q_OS_DARWIN\n            piulinkMacNotifyMouseActivity(m_Window, event.motion.x, event.motion.y);\n#endif\n            m_InputHandler->handleMouseMotionEvent(&event.motion);\n            break;")
    replace_once(session_cpp,
                 "    // This must be called after the decoder is deleted, because\n    // the renderer may want to interact with the window\n    SDL_DestroyWindow(m_Window);",
                 "    // This must be called after the decoder is deleted, because\n    // the renderer may want to interact with the window\n#ifdef Q_OS_DARWIN\n    piulinkMacDetachStreamWindow();\n#endif\n    SDL_DestroyWindow(m_Window);")
    replace_once(session_cpp,
                 "    QThreadPool::globalInstance()->start(new DeferredSessionCleanupTask(this));\n}",
                 "    QThreadPool::globalInstance()->start(new DeferredSessionCleanupTask(this));\n}\n\n"
                 "void Session::setLocalCursorVisible(bool visible)\n{\n"
                 "    if (m_InputHandler != nullptr) {\n        m_InputHandler->setLocalCursorVisible(visible);\n    }\n}")

    vt_metal = streaming / "video/ffmpeg-renderers/vt_metal.mm"
    replace_once(vt_metal,
                 '#include "streaming/session.h"\n#include "streaming/streamutils.h"',
                 '#include "streaming/session.h"\n#include "streaming/receiver-client-engine.h"\n#include "streaming/streamutils.h"')
    replace_once(vt_metal,
                 "          m_LastDrawableWidth(-1),\n          m_LastDrawableHeight(-1),",
                 "          m_LastDrawableWidth(-1),\n          m_LastDrawableHeight(-1),\n          m_LastTopInsetPx(-1),")
    replace_once(vt_metal,
                 "        int drawableWidth, drawableHeight;\n"
                 "        SDL_Metal_GetDrawableSize(m_Window, &drawableWidth, &drawableHeight);\n\n"
                 "        // Check if anything has changed since the last vertex buffer upload\n"
                 "        if (m_VideoVertexBuffer &&\n"
                 "                frame->width == m_LastFrameWidth && frame->height == m_LastFrameHeight &&\n"
                 "                drawableWidth == m_LastDrawableWidth && drawableHeight == m_LastDrawableHeight) {\n"
                 "            // Nothing to do\n"
                 "            return true;\n"
                 "        }\n\n"
                 "        // Determine the correct scaled size for the video region\n"
                 "        SDL_Rect src, dst;\n"
                 "        src.x = src.y = 0;\n"
                 "        src.w = frame->width;\n"
                 "        src.h = frame->height;\n"
                 "        dst.x = dst.y = 0;\n"
                 "        dst.w = drawableWidth;\n"
                 "        dst.h = drawableHeight;\n"
                 "        StreamUtils::scaleSourceToDestinationSurface(&src, &dst);",
                 "        int drawableWidth, drawableHeight;\n"
                 "        SDL_Metal_GetDrawableSize(m_Window, &drawableWidth, &drawableHeight);\n"
                 "        int topInsetPx = piulinkMacVideoTopInsetPixels(m_Window, drawableHeight);\n\n"
                 "        // Check if anything has changed since the last vertex buffer upload\n"
                 "        if (m_VideoVertexBuffer &&\n"
                 "                frame->width == m_LastFrameWidth && frame->height == m_LastFrameHeight &&\n"
                 "                drawableWidth == m_LastDrawableWidth && drawableHeight == m_LastDrawableHeight &&\n"
                 "                topInsetPx == m_LastTopInsetPx) {\n"
                 "            // Nothing to do\n"
                 "            return true;\n"
                 "        }\n\n"
                 "        // Determine the correct scaled size for the video region\n"
                 "        SDL_Rect src, dst;\n"
                 "        src.x = src.y = 0;\n"
                 "        src.w = frame->width;\n"
                 "        src.h = frame->height;\n"
                 "        dst.x = dst.y = 0;\n"
                 "        dst.w = drawableWidth;\n"
                 "        dst.h = std::max(1, drawableHeight - topInsetPx);\n"
                 "        StreamUtils::scaleSourceToDestinationSurface(&src, &dst);")
    replace_once(vt_metal,
                 "        m_LastDrawableWidth = drawableWidth;\n        m_LastDrawableHeight = drawableHeight;",
                 "        m_LastDrawableWidth = drawableWidth;\n        m_LastDrawableHeight = drawableHeight;\n        m_LastTopInsetPx = topInsetPx;")
    replace_once(vt_metal,
                 "        renderPassDescriptor.colorAttachments[0].clearColor = MTLClearColorMake(0.0, 0.0, 0.0, 0.0);",
                 "        renderPassDescriptor.colorAttachments[0].clearColor = MTLClearColorMake(11.0 / 255.0, 12.0 / 255.0, 14.0 / 255.0, 1.0);")
    replace_once(vt_metal,
                 "    int m_LastDrawableWidth;\n    int m_LastDrawableHeight;",
                 "    int m_LastDrawableWidth;\n    int m_LastDrawableHeight;\n    int m_LastTopInsetPx;")

    replace_once(streaming / "input/input.h",
                 "    void setStreamDimensions(int width, int height);",
                 "    void setStreamDimensions(int width, int height);\n\n    void setLocalCursorVisible(bool visible);")
    replace_once(streaming / "input/input.cpp",
                 "void SdlInputHandler::setStreamDimensions(int width, int height)\n{\n"
                 "    if (m_StreamWidth == width && m_StreamHeight == height) {\n        return;\n    }\n\n"
                 "    m_StreamWidth = width;\n    m_StreamHeight = height;\n    updatePointerRegionLock();\n}",
                 "void SdlInputHandler::setStreamDimensions(int width, int height)\n{\n"
                 "    if (m_StreamWidth == width && m_StreamHeight == height) {\n        return;\n    }\n\n"
                 "    m_StreamWidth = width;\n    m_StreamHeight = height;\n    updatePointerRegionLock();\n}\n\n"
                 "void SdlInputHandler::setLocalCursorVisible(bool visible)\n{\n"
                 "    if (!SDL_GetRelativeMouseMode()) {\n"
                 "        m_MouseCursorCapturedVisibilityState = visible ? SDL_ENABLE : SDL_DISABLE;\n"
                 "        SDL_ShowCursor(m_MouseCursorCapturedVisibilityState);\n"
                 "        piulinkSendPiuLinkControl(4, visible ? 1 : 0);\n"
                 "    }\n}")

    mouse_cpp = streaming / "input/mouse.cpp"
    replace_once(mouse_cpp,
                 "        dst.x = dst.y = 0;\n        dst.w = windowWidth;\n        dst.h = windowHeight;",
                 "        int topInsetPt = 0;\n#ifdef Q_OS_DARWIN\n        topInsetPt = piulinkMacVideoTopInsetPoints(m_Window);\n#endif\n        dst.x = 0;\n        dst.y = topInsetPt;\n        dst.w = windowWidth;\n        dst.h = qMax(1, windowHeight - topInsetPt);")
    replace_once(mouse_cpp,
                 "    dst.x = dst.y = 0;\n    dst.w = windowWidth;\n    dst.h = windowHeight;",
                 "    int topInsetPt = 0;\n#ifdef Q_OS_DARWIN\n    topInsetPt = piulinkMacVideoTopInsetPoints(m_Window);\n#endif\n    dst.x = 0;\n    dst.y = topInsetPt;\n    dst.w = windowWidth;\n    dst.h = qMax(1, windowHeight - topInsetPt);")
    replace_once(mouse_cpp,
                 "        dst.x = dst.y = 0;\n        SDL_GetWindowSize(m_Window, &dst.w, &dst.h);",
                 "        int topInsetPt = 0;\n#ifdef Q_OS_DARWIN\n        topInsetPt = piulinkMacVideoTopInsetPoints(m_Window);\n#endif\n        dst.x = 0;\n        dst.y = topInsetPt;\n        SDL_GetWindowSize(m_Window, &dst.w, &dst.h);\n        dst.h = qMax(1, dst.h - topInsetPt);")

    ffmpeg_cpp = streaming / "video/ffmpeg.cpp"
    replace_once(ffmpeg_cpp,
                 "                    // VideoToolbox can decode a changed sequence in place. Report the visible\n"
                 "                    // size for input mapping without interrupting video or asking for a keyframe.\n"
                 "                    const QSize frameSize(frame->width, frame->height);",
                 "                    // VideoToolbox can decode a changed sequence in place. Report the visible\n"
                 "                    // size for input mapping without interrupting video or asking for a keyframe.\n"
                 "                    const QSize frameSize(frame->width, frame->height);\n"
                 "#ifdef Q_OS_DARWIN\n"
                 "                    if (m_FramesOut == 1 || frameSize != lastFrameSize) {\n"
                 "                        const char* cName = \"HEVC\";\n"
                 "                        if (m_VideoFormat & VIDEO_FORMAT_MASK_H264) cName = \"H.264\";\n"
                 "                        else if (m_VideoFormat & VIDEO_FORMAT_MASK_AV1) cName = \"AV1\";\n"
                 "                        else if (m_VideoFormat & VIDEO_FORMAT_MASK_10BIT) cName = \"HEVC 10-bit\";\n"
                 "                        piulinkMacNotifyFirstFrame(frame->width, frame->height, m_StreamFps, cName);\n"
                 "                    }\n"
                 "#endif")
    replace_once(ffmpeg_cpp,
                 "    // Flip stats windows roughly every second\n"
                 "    if (SDL_TICKS_PASSED(SDL_GetTicks(), m_ActiveWndVideoStats.measurementStartTimestamp + 1000)) {\n"
                 "        // Update overlay stats if it's enabled",
                 "    // Flip stats windows roughly every second\n"
                 "    static uint64_t s_PiuLinkActiveBytes = 0;\n"
                 "    static uint32_t s_PiuLinkBytesStartTick = 0;\n"
                 "    if (s_PiuLinkBytesStartTick == 0) {\n"
                 "        s_PiuLinkBytesStartTick = SDL_GetTicks();\n"
                 "    }\n"
                 "    s_PiuLinkActiveBytes += static_cast<uint64_t>(du->fullLength);\n"
                 "    if (SDL_TICKS_PASSED(SDL_GetTicks(), m_ActiveWndVideoStats.measurementStartTimestamp + 1000)) {\n"
                 "#ifdef Q_OS_DARWIN\n"
                 "        {\n"
                 "            VIDEO_STATS macStats = {};\n"
                 "            addVideoStats(m_LastWndVideoStats, macStats);\n"
                 "            addVideoStats(m_ActiveWndVideoStats, macStats);\n"
                 "            uint32_t nowTick = SDL_GetTicks();\n"
                 "            double elapsedSec = std::max(0.25, (nowTick - s_PiuLinkBytesStartTick) / 1000.0);\n"
                 "            double mbps = (static_cast<double>(s_PiuLinkActiveBytes) * 8.0) / (elapsedSec * 1000000.0);\n"
                 "            s_PiuLinkActiveBytes = 0;\n"
                 "            s_PiuLinkBytesStartTick = nowTick;\n"
                 "            double lossPct = macStats.totalFrames > 0\n"
                 "                ? (static_cast<double>(macStats.networkDroppedFrames) * 100.0 / macStats.totalFrames)\n"
                 "                : 0.0;\n"
                 "            uint32_t rttVal = macStats.lastRtt;\n"
                 "            uint32_t rttVar = macStats.lastRttVariance;\n"
                 "            if (rttVal == 0) {\n"
                 "                piulinkGetEstimatedRttInfo(&rttVal, &rttVar);\n"
                 "            }\n"
                 "            double hostAvgMs = macStats.framesWithHostProcessingLatency > 0\n"
                 "                ? (static_cast<double>(macStats.totalHostProcessingLatency) / 10.0 / macStats.framesWithHostProcessingLatency)\n"
                 "                : 0.0;\n"
                 "            double decAvgMs = macStats.decodedFrames > 0\n"
                 "                ? (static_cast<double>(macStats.totalDecodeTime) / macStats.decodedFrames)\n"
                 "                : 0.0;\n"
                 "            double renAvgMs = macStats.renderedFrames > 0\n"
                 "                ? (static_cast<double>(macStats.totalRenderTime) / macStats.renderedFrames)\n"
                 "                : 0.0;\n"
                 "            piulinkMacStreamBarSendTelemetry(macStats.receivedFps, macStats.renderedFps, mbps,\n"
                 "                                             lossPct, static_cast<double>(rttVal), hostAvgMs,\n"
                 "                                             decAvgMs, renAvgMs, 0, true, 0);\n"
                 "        }\n"
                 "#endif\n"
                 "        // Update overlay stats if it's enabled")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=False)
    source = out / "source"
    manifest = json.loads(Path(__file__).with_name("receiver-upstream.json").read_text())
    run("git", "init", "-q", source)
    run("git", "fetch", "--depth=1", manifest["repository"], manifest["commit"], cwd=source)
    run("git", "checkout", "--detach", "FETCH_HEAD", cwd=source)
    run("git", "submodule", "update", "--init", "--recursive", "--depth=1", cwd=source)
    run("git", "apply", Path(__file__).with_name("receiver-geometry.patch").resolve(), cwd=source)
    run(sys.executable, ROOT / "packages/client-security/prepare.py", "macos", source)
    run(sys.executable, CORE / "client.py", "macos", source / "moonlight-common-c/moonlight-common-c/src")
    run(sys.executable, ROOT / "packages/client-core/qt-access/prepare.py", source)
    run(sys.executable, ROOT / "packages/client-core/key-mapping/prepare-qt.py", source)
    brand_engine(source)
    run("git", "apply", Path(__file__).with_name("receiver-headless-loopback.patch").resolve(), cwd=source)
    run("git", "apply", Path(__file__).with_name("receiver-ipv6.patch").resolve(), cwd=source)
    run("git", "apply", Path(__file__).with_name("receiver-hdr-loopback.patch").resolve(), cwd=source)
    run("git", "apply", Path(__file__).with_name("receiver-surround-loopback.patch").resolve(), cwd=source)
    run("git", "apply", Path(__file__).with_name("receiver-yuv444-loopback.patch").resolve(), cwd=source)
    run("git", "apply", Path(__file__).with_name("receiver-av1-loopback.patch").resolve(), cwd=source)
    integrate_client_engine(source)
    lib = source / "PiuLinkCore"
    run(sys.executable, CORE / "apple.py", "macos", lib)
    with (source / "app/app.pro").open("a") as f:
        f.write('\nmacx: LIBS += "$$PWD/../PiuLinkCore/libpiulink_stream_core.a"\n')
    compile_receiver(source, out / "qt", out)


if __name__ == "__main__":
    main()
