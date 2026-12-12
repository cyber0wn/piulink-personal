import AppKit
import Foundation

@main
struct ClipboardTests {
    @MainActor
    static func main() throws {
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }

        func copy(_ text: String) {
            board.declareTypes([.string], owner: nil)
            precondition(board.setString(text, forType: .string))
        }

        func exchange(_ sequence: UInt32? = nil, _ text: String? = nil) -> TextClipboard.Snapshot {
            guard let snapshot = TextClipboard.exchange(.init(sequence: sequence, text: text), on: board) else {
                preconditionFailure("unexpected pasteboard conflict")
            }
            return snapshot
        }

        copy("initial private text")
        let baseline = exchange()
        precondition(baseline.text == nil && !baseline.applied)
        let unchanged = exchange(baseline.sequence)
        precondition(unchanged.text == nil && !unchanged.applied)

        copy("new local copy\n你好 🌱")
        let stale = exchange(baseline.sequence, "do not copy this old remote text")
        precondition(stale.text == "new local copy\n你好 🌱" && !stale.applied)
        precondition(board.string(forType: .string) == stale.text)

        let written = exchange(stale.sequence, "remote copy")
        precondition(written.applied && written.text == nil)
        precondition(written.sequence == UInt32(truncatingIfNeeded: board.changeCount))
        precondition(board.string(forType: .string) == "remote copy")
        let encoded = try JSONEncoder().encode(written)
        let wire = try JSONSerialization.jsonObject(with: encoded) as? [String: Any]
        precondition(wire?["text"] is NSNull)

        board.declareTypes([.png], owner: nil)
        precondition(board.setData(Data([0, 1, 2]), forType: .png))
        let binary = exchange(written.sequence)
        precondition(binary.sequence != written.sequence && binary.text == nil && !binary.applied)
        copy(String(repeating: "a", count: TextClipboard.maximumTextUnits + 1))
        precondition(exchange(binary.sequence).text == nil)

        let empty = exchange(exchange().sequence, "")
        precondition(empty.applied && board.string(forType: .string) == "")

        let valid = String(repeating: "界", count: TextClipboard.maximumTextUnits)
        let body = try JSONSerialization.data(withJSONObject: ["sequence": 1, "text": valid])
        let decoded = try TextClipboard.decodeRequest(body)
        precondition(decoded.text == valid)
        for invalid in [
            Data(#"{"text":"missing sequence"}"#.utf8),
            Data(#"{"sequence":-1,"text":"negative sequence"}"#.utf8),
            Data(#"{"sequence":4294967296,"text":"out of range"}"#.utf8),
            Data(#"{"sequence":1,"text":"abc\u0000def"}"#.utf8),
            try JSONSerialization.data(withJSONObject: ["sequence": 1, "text": valid + "界"]),
            Data(repeating: 0x20, count: TextClipboard.maximumMessageBytes + 1),
        ] {
            precondition((try? TextClipboard.decodeRequest(invalid)) == nil)
        }
        print("Clipboard tests passed on a unique pasteboard.")
    }
}
