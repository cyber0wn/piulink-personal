import AppKit
import Foundation

enum TextClipboard {
    // Match the Windows companion's text and worst-case JSON bounds.
    static let maximumTextUnits = 32 * 1024
    static let maximumMessageBytes = maximumTextUnits * 6 + 256

    struct Request: Decodable {
        let sequence: UInt32?
        let text: String?
    }

    struct Snapshot: Encodable {
        let sequence: UInt32
        let text: String?
        let applied: Bool

        private enum CodingKeys: CodingKey { case sequence, text, applied }

        func encode(to encoder: Encoder) throws {
            var output = encoder.container(keyedBy: CodingKeys.self)
            try output.encode(sequence, forKey: .sequence)
            try output.encode(text, forKey: .text)
            try output.encode(applied, forKey: .applied)
        }
    }

    enum Failure: Error { case invalidRequest }

    static func decodeRequest(_ input: Data) throws -> Request {
        guard input.count <= maximumMessageBytes else { throw Failure.invalidRequest }
        let request = try JSONDecoder().decode(Request.self, from: input)
        if let text = request.text {
            guard request.sequence != nil, accepts(text) else { throw Failure.invalidRequest }
        }
        return request
    }

    static func readRequest(from input: FileHandle) throws -> Request {
        var data = Data()
        while data.count <= maximumMessageBytes {
            let remaining = maximumMessageBytes + 1 - data.count
            guard let bytes = try input.read(upToCount: min(remaining, 8192)), !bytes.isEmpty else {
                break
            }
            data.append(bytes)
        }
        return try decodeRequest(data)
    }

    private static func accepts(_ text: String) -> Bool {
        text.utf16.count <= maximumTextUnits && !text.utf8.contains(0)
    }

    @MainActor
    static func exchange(_ request: Request, on board: NSPasteboard) -> Snapshot? {
        let revision = board.changeCount
        let sequence = UInt32(truncatingIfNeeded: revision)
        if let text = request.text, request.sequence == sequence {
            // AppKit exposes revisions and pasteboard ownership as separate calls.
            // Check immediately before claiming, then check ownership before writing.
            if board.changeCount == revision {
                let claimed = board.declareTypes([.string], owner: nil)
                guard board.changeCount == claimed, board.setString(text, forType: .string) else {
                    return nil
                }
                return Snapshot(sequence: UInt32(truncatingIfNeeded: claimed), text: nil, applied: true)
            }
        }

        // Only report text for a revision that changed since the client last checked.
        // A read racing another copy may retry, but it must not attempt another write.
        for _ in 0..<3 {
            let revision = board.changeCount
            let sequence = UInt32(truncatingIfNeeded: revision)
            var text: String?
            if let known = request.sequence, known != sequence,
                board.types?.contains(.string) == true,
                let value = board.string(forType: .string), accepts(value) {
                text = value
            }
            if board.changeCount == revision {
                return Snapshot(sequence: sequence, text: text, applied: false)
            }
        }
        return nil
    }
}

#if !PIULINK_CLIPBOARD_TESTS
@main
struct ClipboardHelper {
    @MainActor
    static func main() {
        let arguments = Array(CommandLine.arguments.dropFirst())
        if arguments == ["--help"] {
            print("Usage: PiuLinkClipboard reads one clipboard exchange as JSON on standard input.")
            return
        }
        guard arguments.isEmpty else { fail() }

        do {
            let request = try TextClipboard.readRequest(from: .standardInput)
            let snapshot = TextClipboard.exchange(request, on: .general)
            let response = try JSONEncoder().encode(snapshot)
            try FileHandle.standardOutput.write(contentsOf: response)
        } catch {
            fail()
        }
    }

    private static func fail() -> Never {
        FileHandle.standardError.write(Data("Pasteboard exchange unavailable.\n".utf8))
        exit(1)
    }
}
#endif
