import Network
import XCTest

final class ClientChecks: XCTestCase {
    let app = XCUIApplication(bundleIdentifier: "labs.atipiu.piulink.ios")
    private var matte: XCUIElement { app.webViews.firstMatch }
    private var webSettings: XCUIElement { matte.buttons["设置"] }
    private var webAdd: XCUIElement { matte.buttons["新连接"].firstMatch }
    private var webAddress: XCUIElement { matte.textFields.firstMatch }
    private var webContinue: XCUIElement { matte.buttons["继续"] }

    private func matteAction(_ label: String) -> XCUIElement {
        matte.buttons.matching(NSPredicate(format: "label CONTAINS %@", label)).firstMatch
    }

    private func tapMatteAction(_ label: String) {
        let control = matteAction(label)
        XCTAssertTrue(control.waitForExistence(timeout: 10), matte.debugDescription)
        for _ in 0..<4 where !control.isHittable { matte.swipeUp() }
        control.tap()
    }

    private func openNativeSettings() {
        webSettings.tap()
        tapMatteAction("全部高级串流与手柄设置")
    }

    override func setUpWithError() throws {
        continueAfterFailure = false
        XCUIDevice.shared.orientation = .portrait
        if name.contains("testPairingAndApplicationLibrary") { app.launchEnvironment["PIULINK_QA_AUDIO"] = "1" }
        if name.contains("testMatteReferenceScreens") {
            app.launchEnvironment["PIULINK_MATTE_QA_FIXTURE"] = """
            [{"uuid":"reference-main","name":"示例主机 A","activeAddress":"192.0.2.1:48989","online":true,"paired":true,"hasCert":true,"state":"ONLINE","runningGameId":0},
             {"uuid":"reference-laptop","name":"示例主机 B","activeAddress":"192.0.2.2:48989","online":false,"paired":true,"hasCert":true,"state":"OFFLINE","runningGameId":0},
             {"uuid":"reference-work","name":"示例主机 C","activeAddress":"192.0.2.3:48989","online":true,"paired":false,"hasCert":false,"state":"ONLINE","runningGameId":0}]
            """
        }
        app.launch()
        XCTAssertTrue(webSettings.waitForExistence(timeout: 20))
    }

    func testDiagnosticsCancel() {
        openDiagnostics()
        let alert = app.alerts.firstMatch
        XCTAssertTrue(alert.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertTrue(alert.buttons["上传"].exists)
        alert.buttons["取消"].tap()
        XCTAssertFalse(alert.exists)
    }

    func testManualHostCancel() {
        webAdd.tap()
        XCTAssertTrue(webAddress.waitForExistence(timeout: 10))
        XCTAssertTrue(matteAction("扫码").exists)
        webContinue.tap()
        XCTAssertTrue(matte.staticTexts["请输入 P2P 邀请链接、IP 地址或主机名"].exists)
        saveScreenshot("Matte connection validation")
        matte.buttons["关闭"].tap()
        XCTAssertTrue(webAddress.waitForNonExistence(timeout: 5))
    }

    func testMatteHomeAndAbout() {
        saveScreenshot("Matte live iPhone home")
        matte.buttons["关于 PiuLink 与开源社区"].tap()
        XCTAssertTrue(matteAction("GitHub 开源主页").waitForExistence(timeout: 10))
        saveScreenshot("Matte live iPhone about")
        matte.buttons["关闭"].tap()
        XCTAssertTrue(webSettings.waitForExistence(timeout: 5))
    }

    func testMatteReferenceScreens() {
        XCTAssertTrue(matte.staticTexts["示例主机 A"].waitForExistence(timeout: 10), matte.debugDescription)
        XCTAssertTrue(matteAction("示例主机 B").waitForExistence(timeout: 5))
        XCTAssertTrue(matte.buttons["局域网发现"].exists)
        XCTAssertFalse(matteAction("GitHub 开源").exists)
        XCTAssertLessThan(app.frame.width, app.frame.height)
        XCTAssertLessThanOrEqual(app.frame.width, 430)
        saveScreenshot("Matte iPhone fixture home")
        webAdd.tap()
        XCTAssertTrue(webAddress.waitForExistence(timeout: 5))
        saveScreenshot("Matte iPhone fixture add")
        matte.buttons["关闭"].tap()
        webSettings.tap()
        XCTAssertTrue(matteAction("画面与流畅度").waitForExistence(timeout: 5))
        saveScreenshot("Matte iPhone fixture settings")
        matte.buttons["关闭"].tap()
        matte.buttons["关于 PiuLink 与开源社区"].tap()
        XCTAssertTrue(matteAction("GitHub 开源主页").waitForExistence(timeout: 5))
        saveScreenshot("Matte iPhone fixture about")
        matte.buttons["关闭"].tap()
        matte.buttons["设备操作"].tap()
        XCTAssertTrue(matteAction("连接路线选择").waitForExistence(timeout: 5))
        XCTAssertTrue(matteAction("选择启动目标").exists)
        saveScreenshot("Matte iPhone fixture device")
        matte.buttons["关闭"].tap()
        XCTAssertTrue(matteAction("示例主机 B").waitForExistence(timeout: 5))
        matte.buttons["局域网发现"].tap()
        XCTAssertTrue(matteAction("示例主机 C").waitForExistence(timeout: 5))
        XCTAssertTrue(matte.staticTexts["找到 2 台在线电脑"].waitForExistence(timeout: 12))
        tapMatteAction("示例主机 C")
        XCTAssertTrue(matte.staticTexts["示例主机 C"].waitForExistence(timeout: 5))
        XCTAssertFalse(matte.buttons["取消"].exists)
    }

    private func saveScreenshot(_ name: String) {
        let attachment = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }

    private func chooseSettingsSection(_ index: Int) {
        let sections = app.segmentedControls["piulink.settings.section"]
        XCTAssertTrue(sections.waitForExistence(timeout: 10))
        let page = app.scrollViews.containing(.segmentedControl, identifier: "piulink.settings.section").firstMatch
        for _ in 0..<12 where !sections.isHittable { page.swipeDown() }
        let choice = sections.buttons.element(boundBy: index)
        XCTAssertTrue(choice.isHittable, app.debugDescription)
        choice.tap()
        XCTAssertTrue(choice.isSelected)
    }

    func testKeyMappingPickerBackAndDone() {
        openNativeSettings()
        chooseSettingsSection(1)
        let open = app.buttons["piulink.keyMappings.open"]
        let drawer = app.scrollViews.containing(.button, identifier: "piulink.keyMappings.open").firstMatch
        XCTAssertTrue(drawer.waitForExistence(timeout: 10))
        for _ in 0..<12 where !open.isHittable { drawer.swipeUp() }
        XCTAssertTrue(open.isHittable, app.debugDescription)
        open.tap()

        let editor = app.navigationBars["键盘按键映射"]
        let addMapping = editor.buttons["piulink.keyMappings.add"]
        XCTAssertTrue(addMapping.waitForExistence(timeout: 10))
        addMapping.tap()
        let sourcePicker = app.navigationBars["选择本地按键"]
        XCTAssertTrue(sourcePicker.waitForExistence(timeout: 10))
        let snapshot = XCTAttachment(screenshot: app.screenshot())
        snapshot.name = "Hardware key source picker"
        snapshot.lifetime = .keepAlways
        add(snapshot)
        let back = sourcePicker.buttons.firstMatch
        XCTAssertTrue(back.isHittable)
        back.tap()

        let done = editor.buttons["piulink.keyMappings.done"]
        XCTAssertTrue(done.waitForExistence(timeout: 10))
        done.tap()
        XCTAssertTrue(open.waitForExistence(timeout: 10))
        XCTAssertFalse(editor.exists)
    }

    func testEditVideoSizeAndCancel() {
        openNativeSettings()
        app.buttons["720p"].tap()
        let size = app.buttons["piulink.videoSize"]
        XCTAssertTrue(size.waitForExistence(timeout: 10))
        size.tap()
        let dialog = app.alerts["自定义分辨率"]
        XCTAssertTrue(dialog.waitForExistence(timeout: 5))
        XCTAssertEqual(dialog.textFields.element(boundBy: 0).value as? String, "1280")
        XCTAssertEqual(dialog.textFields.element(boundBy: 1).value as? String, "720")
        dialog.buttons["取消"].tap()
        XCTAssertTrue(app.buttons["720p"].isSelected)
        size.tap()
        dialog.buttons["确定"].tap()
        XCTAssertFalse(dialog.exists)
        XCTAssertTrue(app.buttons["自定"].isSelected)
        XCTAssertEqual(size.value as? String, "1280 x 720")
    }

    func testSettingsPersist() {
        openNativeSettings()
        let p720 = app.buttons["720p"]
        let fps = app.buttons["30 FPS"]
        XCTAssertTrue(p720.waitForExistence(timeout: 10), app.debugDescription)
        p720.tap()
        fps.tap()
        app.terminate()
        app.launch()
        openNativeSettings()
        XCTAssertTrue(p720.waitForExistence(timeout: 15), app.debugDescription)
        XCTAssertTrue(p720.isSelected)
        XCTAssertTrue(fps.isSelected)
    }

    func testSharedRustClientPreferencePersists() {
        openNativeSettings()
        let control = app.switches["piulink.settings.sharedRustClient"]
        let drawer = app.scrollViews.containing(.switch, identifier: "piulink.settings.sharedRustClient").firstMatch
        XCTAssertTrue(drawer.waitForExistence(timeout: 10))
        for _ in 0..<12 where !control.isHittable { drawer.swipeUp() }
        XCTAssertTrue(control.isHittable)
        let initial = control.value as? String
        control.tap()
        let selected = control.value as? String
        XCTAssertNotEqual(initial, selected)

        app.terminate()
        app.launch()
        openNativeSettings()
        XCTAssertTrue(drawer.waitForExistence(timeout: 10))
        for _ in 0..<12 where !control.isHittable { drawer.swipeUp() }
        XCTAssertEqual(control.value as? String, selected)
        control.tap()
    }

    func testBitratePresetSelectionPersists() {
        func openPresets() -> (XCUIElement, XCUIElement) {
            openNativeSettings()
            let ten = app.buttons["piulink.settings.bitrate.10"]
            let thirtyFive = app.buttons["piulink.settings.bitrate.35"]
            let settings = app.scrollViews.containing(.segmentedControl, identifier: nil).firstMatch
            XCTAssertTrue(settings.waitForExistence(timeout: 10))
            for _ in 0..<5 where !ten.isHittable { settings.swipeUp(velocity: .slow) }
            XCTAssertTrue(ten.isHittable)
            XCTAssertTrue(thirtyFive.isHittable)
            return (ten, thirtyFive)
        }

        var (ten, thirtyFive) = openPresets()
        ten.tap()
        XCTAssertTrue(ten.isSelected)
        thirtyFive.tap()
        XCTAssertTrue(thirtyFive.isSelected)
        XCTAssertFalse(ten.isSelected)
        app.terminate()
        app.launch()
        (ten, thirtyFive) = openPresets()
        XCTAssertTrue(thirtyFive.isSelected)
        ten.tap()
        XCTAssertTrue(ten.isSelected)
    }

    func testSettingsControls() {
        openNativeSettings()
        var checked: [String] = []
        for section in 0..<3 {
            chooseSettingsSection(section)
            let controls = app.segmentedControls.matching(NSPredicate(format: "identifier != %@", "piulink.settings.section"))
            for control in controls.allElementsBoundByIndex {
                let choices = control.buttons.allElementsBoundByIndex
                guard let original = choices.first(where: { $0.isSelected }) else { continue }
                let pane = app.scrollViews.containing(.segmentedControl, identifier: "piulink.settings.section").firstMatch
                for _ in 0..<12 where !original.isHittable { pane.swipeUp() }
                guard original.isHittable else { continue }
                for choice in choices where choice.isHittable && choice.isEnabled && !choice.isSelected {
                    let name = choice.label
                    choice.tap()
                    let alert = app.alerts.firstMatch
                    if alert.exists {
                        let cancel = alert.buttons.matching(NSPredicate(format: "label IN %@", ["取消", "Cancel"])).firstMatch
                        let ok = alert.buttons.matching(NSPredicate(format: "label IN %@", ["确定", "OK"])).firstMatch
                        if cancel.exists { cancel.tap() } else if ok.exists { ok.tap() }
                    } else {
                        XCTAssertTrue(choice.isSelected, "Setting: " + name)
                    }
                    checked.append("\(section):\(name)")
                }
                if original.isHittable && !original.isSelected { original.tap() }
            }
        }
        let output = XCTAttachment(string: checked.joined(separator: "\n"))
        output.name = "Settings options exercised"
        output.lifetime = .keepAlways
        add(output)
        XCTAssertGreaterThan(checked.count, 10)
    }

    func testMatteSettingsSections() {
        openNativeSettings()
        chooseSettingsSection(0)
        XCTAssertTrue(app.buttons["720p"].exists)
        saveScreenshot("Matte picture settings")
        chooseSettingsSection(3)
        let transparency = app.switches["piulink.settings.transparency"]
        XCTAssertTrue(transparency.waitForExistence(timeout: 5))
        let initial = transparency.value as? String
        transparency.tap()
        XCTAssertNotEqual(transparency.value as? String, initial)
        transparency.tap()
        XCTAssertEqual(transparency.value as? String, initial)
        app.buttons["piulink.home.computers"].tap()
        XCTAssertTrue(webSettings.waitForExistence(timeout: 5))
    }
    func testUploadReceipt() {
        openDiagnostics()
        app.alerts.buttons["上传"].tap()
        XCTAssertTrue(app.alerts["上传成功"].waitForExistence(timeout: 30), app.debugDescription)
        app.alerts.buttons["好"].tap()
    }

    private func openDiagnostics() {
        webSettings.tap()
        tapMatteAction("查看与上传诊断日志")
    }

    func testCheckSelectedHostConnection() throws {
        let hostID = UUID().uuidString
        let name = "Reachability Fixture " + String(hostID.prefix(8))
        let queue = DispatchQueue(label: "piulink.test.reachability")
        let parameters = NWParameters.tcp
        parameters.requiredLocalEndpoint = .hostPort(host: "127.0.0.1", port: .any)
        let listener = try NWListener(using: parameters)
        var responseHostID = hostID
        let listening = expectation(description: "Custom loopback HTTP port is ready")
        listener.stateUpdateHandler = { state in
            if case .ready = state { listening.fulfill() }
        }
        listener.newConnectionHandler = { connection in
            connection.start(queue: queue)
            let method = "GET /serverinfo "
            connection.receive(minimumIncompleteLength: method.utf8.count, maximumLength: 4096) { request, _, _, _ in
                guard let request, String(decoding: request, as: UTF8.self).hasPrefix(method) else {
                    connection.cancel()
                    return
                }
                let xml = "<root status_code=\"200\"><hostname>\(name)</hostname><uniqueid>\(responseHostID)</uniqueid><PairStatus>0</PairStatus></root>"
                let reply = "HTTP/1.1 200 OK\r\nContent-Type: text/xml\r\nContent-Length: \(xml.utf8.count)\r\nConnection: close\r\n\r\n\(xml)"
                connection.send(content: Data(reply.utf8), completion: .contentProcessed { _ in connection.cancel() })
            }
        }
        listener.start(queue: queue)
        defer { listener.cancel() }
        wait(for: [listening], timeout: 5)
        let port = try XCTUnwrap(listener.port).rawValue

        func button(_ english: String, _ chinese: String, in container: XCUIElement) -> XCUIElement {
            container.buttons.matching(NSPredicate(format: "label IN %@", [english, chinese])).firstMatch
        }
        webAdd.tap()
        let field = webAddress
        XCTAssertTrue(field.waitForExistence(timeout: 5))
        field.tap()
        field.typeText("127.0.0.1:\(port)")
        let submit = webContinue
        XCTAssertTrue(submit.isEnabled, app.debugDescription)
        submit.tap()
        // Some keyboard configurations commit composed text before submitting the alert.
        if field.exists {
            submit.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
        }
        let cardTitle = app.staticTexts[name]
        XCTAssertTrue(cardTitle.waitForExistence(timeout: 15), app.debugDescription)

        func openFixtureDetails() throws {
            let details = matte.buttons["设备操作"]
            XCTAssertTrue(details.waitForExistence(timeout: 8), matte.debugDescription)
            details.tap()
            XCTAssertTrue(matteAction("连接路线选择").waitForExistence(timeout: 5), matte.debugDescription)
        }

        func checkHost(_ message: String) throws {
            try openFixtureDetails()
            tapMatteAction("连接诊断助手")
            XCTAssertTrue(matte.staticTexts[message].waitForExistence(timeout: 10), matte.debugDescription)
        }

        try checkHost("主机已响应，标识与所选主机一致。")
        func openRoutes() throws {
            try openFixtureDetails()
            tapMatteAction("连接路线选择")
            XCTAssertTrue(app.buttons["piulink.routes.automatic"].waitForExistence(timeout: 5), app.debugDescription)
        }
        try openRoutes()
        let addressButton = app.buttons.matching(identifier: "piulink.routes.address").matching(NSPredicate(format: "label == %@", "127.0.0.1:\(port)")).firstMatch
        XCTAssertTrue(addressButton.exists)
        XCTAssertFalse(app.buttons["piulink.routes.p2p"].exists, "A direct-only saved host has no invitation tunnel to start")
        saveScreenshot("Matte saved routes")
        app.buttons["piulink.matteSheet.close"].tap()
        XCTAssertTrue(cardTitle.waitForExistence(timeout: 5))

        try openRoutes()
        queue.sync { responseHostID = UUID().uuidString }
        addressButton.tap()
        let unavailable = app.alerts.matching(NSPredicate(format: "label IN %@", ["Route unavailable", "连接路线不可用"])).firstMatch
        XCTAssertTrue(unavailable.waitForExistence(timeout: 10), app.debugDescription)
        button("OK", "确定", in: unavailable).tap()
        try checkHost("响应的主机与所选主机不符。")
        let stopped = expectation(description: "The selected host stopped listening")
        listener.stateUpdateHandler = { state in
            if case .cancelled = state { stopped.fulfill() }
        }
        listener.cancel()
        wait(for: [stopped], timeout: 5)
        try checkHost("未收到有效的主机响应。")
        try openFixtureDetails()
        tapMatteAction("移除设备")
        tapMatteAction("确认移除")
    }

    func testPairingAndApplicationLibrary() throws {
        let label = "PiuLink Simulator Host"
        let host = app.staticTexts[label].firstMatch
        if !host.waitForExistence(timeout: 4) {
            let tile = webAdd
            tile.tap()
            let field = webAddress
            field.tap()
            field.typeText("127.0.0.1")
            webContinue.tap()
            XCTAssertTrue(host.waitForExistence(timeout: 25), app.debugDescription)
        }
        // Refresh a reachable Host that is already listed without presenting a connection failure.
        webAdd.tap()
        let duplicate = webAddress
        XCTAssertTrue(duplicate.waitForExistence(timeout: 5))
        duplicate.tap()
        duplicate.typeText("127.0.0.1:47989")
        webContinue.tap()
        let pair = matte.buttons["配对并连接"].firstMatch
        let ready = expectation(for: NSPredicate(format: "hittable == true"), evaluatedWith: pair)
        wait(for: [ready], timeout: 15)
        XCTAssertFalse(app.alerts.firstMatch.exists)
        XCTAssertEqual(app.staticTexts.matching(identifier: label).count, 1)
        XCTAssertTrue(host.isHittable, "The exact added Host should be in view.")
        pair.tap()
        let required = matte.staticTexts["目标主机未启用设备授权，请升级对方 PiuLink 后重试。"]
        XCTAssertTrue(required.waitForExistence(timeout: 15), matte.debugDescription)
        XCTAssertFalse(matte.staticTexts["配对电脑"].exists)
    }
}

final class InviteScannerChecks: XCTestCase {
    func testScanOpensAndCancels() {
        continueAfterFailure = false
        let app = XCUIApplication(bundleIdentifier: "labs.atipiu.piulink.ios")
        app.launch()

        let webAdd = app.webViews.firstMatch.buttons["新连接"].firstMatch
        if webAdd.waitForExistence(timeout: 5) {
            webAdd.tap()
            let scanner = app.webViews.firstMatch.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "扫描二维码")).firstMatch
            XCTAssertTrue(scanner.waitForExistence(timeout: 5))
            scanner.tap()
        } else {
            let add = app.buttons["piulink.home.add"].firstMatch
            XCTAssertTrue(add.waitForExistence(timeout: 10), app.debugDescription)
            add.tap()
            app.buttons["piulink.invite.scan.open"].tap()
        }

        let cancel = app.buttons["piulink.invite.scan.cancel"]
        XCTAssertTrue(cancel.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertTrue(app.buttons["piulink.invite.scan.gallery"].exists)
        XCTAssertTrue(app.buttons["piulink.invite.scan.paste"].exists)

        let system = XCUIApplication(bundleIdentifier: "com.apple.springboard")
        let permission = system.alerts.firstMatch
        let deny = ["不允许", "不允許", "Don’t Allow", "Don't Allow"]
            .map { permission.buttons[$0].firstMatch }
            .first { $0.exists }
        if let deny {
            deny.tap()
            XCTAssertTrue(app.buttons["piulink.invite.scan.settings"].waitForExistence(timeout: 5))
        }
        cancel.tap()
        XCTAssertTrue(cancel.waitForNonExistence(timeout: 5))
    }
}
