import XCTest

final class ProtectedStreamingChecks: XCTestCase {
    func testAuthorizedDesktopReceivesMediaAndInput() throws {
        continueAfterFailure = false
        let env = ProcessInfo.processInfo.environment
        guard let run = env["PIULINK_QA_RUN"], UUID(uuidString: run) != nil else {
            throw XCTSkip("Run with protected-peer.py to start the isolated Host.")
        }
        let endpoint = try XCTUnwrap(env["PIULINK_QA_ENDPOINT"])
        let fingerprint = try XCTUnwrap(env["PIULINK_QA_FINGERPRINT"])
        let password = try XCTUnwrap(env["PIULINK_QA_PASSWORD"])
        let app = XCUIApplication(bundleIdentifier: "labs.atipiu.piulink.ios")
        app.launchEnvironment["PIULINK_QA_RUN"] = run
        app.launch()
        let web = app.webViews.firstMatch
        let add = web.buttons["新连接"].firstMatch
        XCTAssertTrue(add.waitForExistence(timeout: 15))
        add.tap()
        let address = web.textFields.firstMatch
        address.tap()
        address.typeText(endpoint)
        web.buttons["继续"].tap()
        let pair = web.buttons["配对并连接"].firstMatch
        XCTAssertTrue(pair.waitForExistence(timeout: 25), web.debugDescription)
        pair.tap()

        let pin = app.alerts["核对主机标识"].textFields.firstMatch
        XCTAssertTrue(pin.waitForExistence(timeout: 20), app.debugDescription)
        pin.tap()
        pin.typeText(fingerprint)
        XCTAssertEqual((pin.value as? String)?.lowercased(), fingerprint.lowercased())
        let verify = app.alerts.buttons["验证并连接"]
        let enabled = expectation(for: NSPredicate(format: "enabled == true AND hittable == true"), evaluatedWith: verify)
        wait(for: [enabled], timeout: 8)
        verify.tap()
        XCTAssertTrue(pin.waitForNonExistence(timeout: 5), app.debugDescription)
        let secret = web.secureTextFields.firstMatch
        XCTAssertTrue(secret.waitForExistence(timeout: 25), app.debugDescription)
        secret.tap()
        secret.typeText(password)
        web.buttons["验证密码并连接"].tap()

        let streamMenu = app.buttons["piulink.stream.menu"].firstMatch
        XCTAssertTrue(streamMenu.waitForExistence(timeout: 35), app.debugDescription)
        streamMenu.tap()
        app.buttons["piulink.stream.tab.input"].tap()
        let microphone = app.buttons["piulink.stream.microphone"]
        XCTAssertTrue(microphone.waitForExistence(timeout: 10))
        XCTAssertEqual(microphone.label, "共享本机麦克风")
        app.buttons["piulink.stream.close"].tap()
        // Touch the stream until the headless Host acknowledges the real control packet.
        // The runner independently checks the first video and non-silent audio callbacks.
        for _ in 0..<10 {
            Thread.sleep(forTimeInterval: 1.5)
            app.coordinate(withNormalizedOffset: CGVector(dx: 0.52, dy: 0.47)).tap()
        }
    }
}
