import Foundation

func testDefaultInputRoute() throws {
    enum Failure: Error { case assertion(String) }
    func expect(_ condition: Bool, _ message: String) throws {
        if !condition { throw Failure.assertion(message) }
    }

    let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
    defer { try? FileManager.default.removeItem(at: directory) }
    let journal = directory.appendingPathComponent("microphone-route.json")
    let target = "BlackHole2ch_UID"
    var current: String? = "original"
    var connected = Set([target, "original", "manually selected"])
    var permitWrite = true
    var reportSuccess = true
    var recordedBeforeSetter = false
    var switches = [String]()
    var date = Date(timeIntervalSince1970: 10_000)
    let route = DefaultInputRoute(journal: journal, current: { current }, canSelect: { connected.contains($0) },
        select: { device, expected in
            guard current == expected else { return false }
            recordedBeforeSetter = FileManager.default.fileExists(atPath: journal.path)
            if permitWrite {
                switches.append(device)
                current = device
            }
            return permitWrite && reportSuccess
        }, now: { date })

    try expect(try route.acquire(), "selected loopback becomes the default")
    try expect(recordedBeforeSetter && current == target, "write-ahead journal precedes CoreAudio call")
    try expect(try route.recover(), "clean end restores the original UID")
    try expect(current == "original" && switches == [target, "original"], "expected set/restore pair")

    try expect(try route.acquire(), "second lease starts normally")
    current = "manually selected"
    try expect(try route.recover(), "a different current default supersedes the lease")
    try expect(current == "manually selected" && switches.last == target, "user selection remains unchanged")

    current = target
    try expect(try !route.acquire(), "an already chosen target is not owned by PiuLink")
    current = nil
    try expect(try !route.acquire(), "no known original input means no automatic change")
    try expect(!FileManager.default.fileExists(atPath: journal.path), "no journal for untouched inputs")

    current = "original"
    try expect(try route.acquire(), "start before disappearance")
    connected.remove("original")
    try expect(try !route.recover(), "missing prior UID remains recoverable")
    try expect(FileManager.default.fileExists(atPath: journal.path) && current == target, "retain journal after missing previous device")
    try expect(try !route.acquire(), "an outstanding lease cannot be replaced")
    connected.insert("original")
    try expect(try route.recover() && current == "original", "retry after a device returns")

    permitWrite = false
    try expect(try !route.acquire(), "setter refusal does not report a new lease")
    try expect(try !route.recover(), "unconfirmed writes retain recent recovery state")
    date.addTimeInterval(3)
    try expect(try route.recover() && current == "original", "clear a refused change after its settling period")

    permitWrite = true
    reportSuccess = false
    try expect(try !route.acquire() && current == target, "simulate a write that lands without acknowledgement")
    reportSuccess = true
    let reopened = DefaultInputRoute(journal: journal, current: route.current, canSelect: route.canSelect,
        select: route.select, now: route.now)
    try expect(try reopened.recover() && current == "original", "a new process can restore after an unacknowledged write")
    print("Mac microphone default-input policy checks passed.")
}
