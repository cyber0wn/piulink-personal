import CryptoKit
import Darwin
import Foundation
import ImageIO
import Vision

@main
struct DeviceSigner {
    private typealias SigningKey = P256.Signing.PrivateKey

    private static var keyFileURL: URL {
        let support = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? URL(fileURLWithPath: NSHomeDirectory()).appendingPathComponent("Library/Application Support", isDirectory: true)
        return support.appendingPathComponent("PiuLink/device-access-x963.bin", isDirectory: false)
    }

    private static var legacyRawKeyURL: URL {
        let support = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? URL(fileURLWithPath: NSHomeDirectory()).appendingPathComponent("Library/Application Support", isDirectory: true)
        return support.appendingPathComponent("PiuLink/device-proof-key.bin", isDirectory: false)
    }

    private static func readKey() throws -> SigningKey? {
        let url = keyFileURL
        if FileManager.default.fileExists(atPath: url.path) {
            let x963 = try Data(contentsOf: url)
            return try SigningKey(x963Representation: x963)
        }
        let legacy = legacyRawKeyURL
        if FileManager.default.fileExists(atPath: legacy.path) {
            let raw = try Data(contentsOf: legacy)
            let migrated = try SigningKey(rawRepresentation: raw)
            try? migrated.x963Representation.write(to: url, options: .atomic)
            chmod(url.path, 0o600)
            return migrated
        }
        return nil
    }

    private static func signingKey() throws -> SigningKey {
        if let key = try? readKey() { return key }
        let key = SigningKey()
        let url = keyFileURL
        try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        try key.x963Representation.write(to: url, options: .atomic)
        chmod(url.path, 0o600)
        return key
    }

    private static func readQr(_ path: String) throws -> String? {
        let url = URL(fileURLWithPath: path)
        let size = try url.resourceValues(forKeys: [.fileSizeKey, .isRegularFileKey])
        guard size.isRegularFile == true, let bytes = size.fileSize, (1...24_000_000).contains(bytes),
              let source = CGImageSourceCreateWithURL(url as CFURL, nil),
              let image = CGImageSourceCreateThumbnailAtIndex(source, 0, [
                kCGImageSourceCreateThumbnailFromImageAlways: true,
                kCGImageSourceCreateThumbnailWithTransform: true,
                kCGImageSourceThumbnailMaxPixelSize: 3072
              ] as CFDictionary) else { return nil }
        let request = VNDetectBarcodesRequest()
        request.symbologies = [.qr]
        try VNImageRequestHandler(cgImage: image).perform([request])
        let messages = Set((request.results ?? []).compactMap { $0.payloadStringValue })
        guard messages.count == 1, let message = messages.first, message.utf8.count <= 2048 else { return nil }
        return message
    }

    static func main() {
        let values = CommandLine.arguments.dropFirst()
        if values.count == 2, values.first == "--read-invite-qr", let path = values.last {
            guard let message = try? readQr(path), let encoded = try? JSONEncoder().encode(message) else {
                exit(EX_DATAERR)
            }
            FileHandle.standardOutput.write(encoded)
            return
        }
        guard values.count == 3, values.allSatisfy({ value in
            value.utf8.count == 64 && value.utf8.allSatisfy { (48...57).contains($0) || (65...70).contains($0) }
        }) else { exit(EX_USAGE) }
        do {
            let key = try signingKey()
            let transcript = Data((["piulink-device-access-v1"] + values).joined(separator: "\n").utf8)
            let signature = try key.signature(for: transcript)
            let proof = ["key": key.publicKey.derRepresentation.base64EncodedString(),
                         "signature": signature.derRepresentation.base64EncodedString()]
            let encoded = try JSONEncoder().encode(proof)
            FileHandle.standardOutput.write(encoded)
            FileHandle.standardOutput.write(Data([10]))
        } catch {
            FileHandle.standardError.write(Data("Device signing failed (\(error.localizedDescription))\n".utf8))
            exit(EX_UNAVAILABLE)
        }
    }
}
