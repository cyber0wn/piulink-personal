import CoreVideo
import Darwin
import Foundation

final class Av1Encoder {
    private let encoder: OpaquePointer
    private let width: Int
    private let height: Int
    private var submitted = false
    private var finished = false

    init(width: Int, height: Int, fps: Int, bitrate: Int) throws {
        guard let encoder = piu_av1_open(Int32(width), Int32(height), Int32(fps), Int32(bitrate)) else {
            throw CaptureFailure("Unable to initialize SVT-AV1 for \(width) × \(height) at \(fps) FPS.")
        }
        self.encoder = encoder
        self.width = width
        self.height = height
    }

    deinit { piu_av1_close(encoder) }

    func encode(_ image: CVPixelBuffer, keyframe: Bool) throws -> Data {
        guard CVPixelBufferGetPixelFormatType(image) == kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
              CVPixelBufferGetWidth(image) == width, CVPixelBufferGetHeight(image) == height,
              CVPixelBufferGetPlaneCount(image) == 2,
              CVPixelBufferLockBaseAddress(image, .readOnly) == kCVReturnSuccess else {
            throw CaptureFailure("ScreenCaptureKit did not provide a matching NV12 frame for AV1.")
        }
        defer { CVPixelBufferUnlockBaseAddress(image, .readOnly) }
        guard let y = CVPixelBufferGetBaseAddressOfPlane(image, 0),
              let uv = CVPixelBufferGetBaseAddressOfPlane(image, 1) else {
            throw CaptureFailure("ScreenCaptureKit returned an unreadable NV12 plane.")
        }
        return try encode(
            y.assumingMemoryBound(to: UInt8.self), yStride: CVPixelBufferGetBytesPerRowOfPlane(image, 0),
            uv.assumingMemoryBound(to: UInt8.self), uvStride: CVPixelBufferGetBytesPerRowOfPlane(image, 1),
            keyframe: keyframe
        )
    }

    private func encode(
        _ y: UnsafePointer<UInt8>, yStride: Int, _ uv: UnsafePointer<UInt8>, uvStride: Int, keyframe: Bool
    ) throws -> Data {
        guard piu_av1_submit(encoder, y, Int32(yStride), uv, Int32(uvStride), keyframe) else {
            throw CaptureFailure("SVT-AV1 could not submit the NV12 frame.")
        }
        submitted = true
        // In RTC mode SVT-AV1 produces one packet per submission. Asking for
        // another packet before sending a frame blocks the capture queue.
        guard let unit = try receive() else {
            throw CaptureFailure("SVT-AV1 did not produce a real-time access unit.")
        }
        return unit
    }

    private func receive() throws -> Data? {
        var bytes: UnsafePointer<UInt8>?
        var size: UInt32 = 0
        switch piu_av1_receive(encoder, &bytes, &size) {
        case 1:
            guard let bytes else { throw CaptureFailure("SVT-AV1 returned an invalid packet.") }
            return Data(bytes: bytes, count: Int(size))
        case 2:
            return nil
        default:
            throw CaptureFailure("SVT-AV1 could not read an encoded access unit.")
        }
    }

    func finish(write: (Data) throws -> Void) throws {
        guard submitted, !finished else { return }
        finished = true
        guard piu_av1_flush(encoder) else {
            throw CaptureFailure("SVT-AV1 could not finish encoding.")
        }
        while let unit = try receive() { try write(unit) }
    }

    static func supportsCapture() -> Bool {
        do {
            let bitrate = captureBitrateBps(width: 1280, height: 720, fps: 30)
            let encoder = try Av1Encoder(width: 1280, height: 720, fps: 30, bitrate: bitrate)
            let pixels = 1280 * 720
            let frame = [UInt8](repeating: 128, count: pixels + pixels / 2)
            let unit = try frame.withUnsafeBufferPointer { buffer in
                let y = buffer.baseAddress!
                return try encoder.encode(y, yStride: 1280, y + pixels, uvStride: 1280, keyframe: true)
            }
            try encoder.finish { _ in }
            // SVT starts an independently decodable temporal unit with a
            // delimiter OBU followed by its sequence header OBU.
            return unit.starts(with: [0x12, 0x00, 0x0a])
        } catch {
            return false
        }
    }

    static func runFixture(
        width: Int, height: Int, fps: Int, bitrate: Int, frames: Int, write: (Data) throws -> Void
    ) throws {
        let encoder = try Av1Encoder(width: width, height: height, fps: fps, bitrate: bitrate)
        let keyframe = DispatchSemaphore(value: 0)
        _ = signal(SIGPIPE, SIG_IGN)
        _ = signal(SIGUSR1, SIG_IGN)
        let source = DispatchSource.makeSignalSource(signal: SIGUSR1, queue: .global())
        source.setEventHandler { keyframe.signal() }
        source.resume()
        defer { source.cancel() }

        let start = DispatchTime.now().uptimeNanoseconds
        let frameInterval = UInt64(1_000_000_000 / fps)
        let pixels = width * height
        var frame = [UInt8](repeating: 128, count: pixels + pixels / 2)
        for index in 0..<frames {
            let deadline = start + UInt64(index) * frameInterval
            let now = DispatchTime.now().uptimeNanoseconds
            if deadline > now { Thread.sleep(forTimeInterval: Double(deadline - now) / 1_000_000_000) }

            for row in 0..<height {
                let block = (row / 24 + index / 3) % 14
                frame.withUnsafeMutableBufferPointer { buffer in
                    _ = memset(buffer.baseAddress! + row * width, 25 + Int32(block) * 14, width)
                }
            }
            let requested = keyframe.wait(timeout: .now()) == .success
            let unit = try frame.withUnsafeBufferPointer { buffer in
                let y = buffer.baseAddress!
                return try encoder.encode(y, yStride: width, y + pixels, uvStride: width,
                                          keyframe: index == 0 || requested)
            }
            try write(unit)
        }
        try encoder.finish(write: write)
    }
}
