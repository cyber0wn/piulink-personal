// A loopback-only test fixture. It generates pictures in memory and never
// opens ScreenCaptureKit, an audio device, or a desktop window.
import CoreMedia
import CoreVideo
import Darwin
import Foundation
import VideoToolbox

private let displayID = 314159265
private let maxSeconds = 120
private let maxAccessUnit = 8 * 1024 * 1024
private let startCode: [UInt8] = [0, 0, 0, 1]

private func fixtureVirtualDisplays() -> [[String: Any]] {
    guard let root = ProcessInfo.processInfo.environment["PIULINK_TEST_VIRTUAL_DISPLAY_ROOT"],
          let paths = try? FileManager.default.contentsOfDirectory(at: URL(fileURLWithPath: root),
                                                                   includingPropertiesForKeys: nil) else { return [] }
    return paths.sorted { $0.lastPathComponent < $1.lastPathComponent }.compactMap { file in
        guard file.lastPathComponent.hasPrefix("virtual-"), file.pathExtension == "json",
              let data = try? Data(contentsOf: file) else { return nil }
        return (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
    }
}

private struct FixtureDisplayMode: Encodable {
    let id: Int32
    let width: Int
    let height: Int
    let pixelWidth: Int
    let pixelHeight: Int
    let refreshRate: Int

    init(_ id: Int32, _ width: Int, _ height: Int, refreshRate: Int = 60) {
        self.id = id
        self.width = width
        self.height = height
        pixelWidth = width
        pixelHeight = height
        self.refreshRate = refreshRate
    }
}

private enum FixtureDisplayModes {
    private struct Command: Decodable {
        let displayId: UInt32
        let expectedCurrentId: Int32
        let modeId: Int32
    }

    private struct Catalog {
        let state: URL
        let modes: [FixtureDisplayMode]

        var current: FixtureDisplayMode {
            let saved = try? String(contentsOf: state, encoding: .utf8)
            return modes.first { String($0.id) == saved } ?? modes[0]
        }
    }

    private static func catalog(_ id: UInt32) -> Catalog? {
        let environment = ProcessInfo.processInfo.environment
        if id == displayID, let path = environment["PIULINK_TEST_PHYSICAL_MODE_STATE"] {
            return Catalog(state: URL(fileURLWithPath: path), modes: [FixtureDisplayMode(1, 1920, 1080),
                FixtureDisplayMode(2, 1600, 900), FixtureDisplayMode(3, 1440, 900)])
        }
        guard let root = environment["PIULINK_TEST_VIRTUAL_DISPLAY_ROOT"],
              let row = fixtureVirtualDisplays().first(where: { $0["id"] as? UInt32 == id }),
              let width = row["width"] as? Int, let height = row["height"] as? Int,
              let fps = row["fps"] as? Int, let state = row["modeState"] as? String else { return nil }
        let modes = [FixtureDisplayMode(1, width, height, refreshRate: fps),
                     FixtureDisplayMode(2, 1920, 1080, refreshRate: fps),
                     FixtureDisplayMode(3, 1440, 810, refreshRate: fps)]
        return Catalog(state: URL(fileURLWithPath: root).appendingPathComponent(state), modes: modes)
    }

    static func run(_ args: [String]) throws {
        func reply(_ body: [String: Any]) throws {
            var bytes = try JSONSerialization.data(withJSONObject: body)
            bytes.append(10)
            try FileHandle.standardOutput.write(contentsOf: bytes)
        }

        func json(_ mode: FixtureDisplayMode) throws -> Any {
            try JSONSerialization.jsonObject(with: JSONEncoder().encode(mode))
        }

        if args.count == 2, args[0] == "--display-modes", let id = UInt32(args[1]), let output = catalog(id) {
            try reply(["displayId": id, "current": json(output.current), "modes": output.modes.map(json)])
            return
        }
        guard args == ["--display-mode-command"] else { throw FixtureError("Invalid mode command") }
        var originals: [UInt32: (URL, Int32)] = [:]
        defer {
            for (id, (state, mode)) in originals where catalog(id)?.state == state {
                try? String(mode).write(to: state, atomically: true, encoding: .utf8)
            }
        }
        while let line = readLine() {
            guard let command = try? JSONDecoder().decode(Command.self, from: Data(line.utf8)),
                  let output = catalog(command.displayId), command.expectedCurrentId == output.current.id,
                  let next = output.modes.first(where: { $0.id == command.modeId }) else {
                try reply(["status": "error", "error": "invalid_mode"])
                continue
            }
            let previous = output.current
            if originals[command.displayId]?.0 != output.state {
                originals[command.displayId] = (output.state, previous.id)
            }
            if command.displayId != displayID, let root = ProcessInfo.processInfo.environment["PIULINK_TEST_VIRTUAL_DISPLAY_ROOT"],
               FileManager.default.fileExists(atPath: URL(fileURLWithPath: root).appendingPathComponent("fail-mode-command").path) {
                throw FixtureError("Intentional virtual mode helper failure")
            }
            try String(next.id).write(to: output.state, atomically: true, encoding: .utf8)
            try reply(["status": "ready", "displayId": command.displayId, "previous": json(previous), "current": json(next)])
        }
    }
}

private struct FixtureError: Error {
    let message: String
    init(_ message: String) { self.message = message }
}

private enum AV1Fixture {
    private static var capturePath: String? {
        let environment = ProcessInfo.processInfo.environment
        guard environment["PIULINK_TEST_HEADLESS_AV1"] == "1",
              let path = environment["PIULINK_TEST_HEADLESS_AV1_CAPTURE"], path.hasPrefix("/"),
              URL(fileURLWithPath: path).lastPathComponent == "PiuLinkCapture",
              FileManager.default.isExecutableFile(atPath: path) else { return nil }
        return path
    }

    static func isAvailable() -> Bool {
        guard let path = capturePath else { return false }
        let process = Process()
        let output = Pipe()
        let finished = DispatchSemaphore(value: 0)
        process.executableURL = URL(fileURLWithPath: path)
        process.arguments = ["--encoder-capabilities"]
        process.standardInput = FileHandle.nullDevice
        process.standardOutput = output
        process.standardError = FileHandle.nullDevice
        process.terminationHandler = { _ in finished.signal() }
        guard (try? process.run()) != nil else { return false }
        if finished.wait(timeout: .now() + .milliseconds(1300)) == .timedOut {
            if process.isRunning { _ = kill(process.processIdentifier, SIGKILL) }
            process.waitUntilExit()
            return false
        }
        guard process.terminationStatus == 0,
              let data = try? output.fileHandleForReading.read(upToCount: 1024),
              data.count < 1024 else { return false }
        return String(decoding: data, as: UTF8.self).split(whereSeparator: \.isWhitespace).contains("av1")
    }

    static func run(_ args: [String]) throws {
        guard let path = capturePath else { throw FixtureError("Packaged AV1 fixture capture is unavailable") }
        var nativeArgs = ([path, "--av1-fixture"] + args).map { strdup($0) }
        defer { nativeArgs.forEach { free($0) } }
        guard nativeArgs.allSatisfy({ $0 != nil }) else { throw FixtureError("Could not build AV1 fixture arguments") }
        nativeArgs.append(nil)
        _ = nativeArgs.withUnsafeMutableBufferPointer { execv(path, $0.baseAddress!) }
        throw FixtureError("Could not start packaged AV1 fixture capture (errno \(errno))")
    }
}

private func check(_ status: OSStatus, _ operation: String) throws {
    guard status == noErr else { throw FixtureError("\(operation) failed (\(status))") }
}

private enum Codec: String, CaseIterable {
    case h264, hevc
    case hevcMain10 = "hevc-main10"
    case hevc444 = "hevc-444"
    case hevc444Main10 = "hevc-444-main10"

    var type: CMVideoCodecType { self == .h264 ? kCMVideoCodecType_H264 : kCMVideoCodecType_HEVC }
    var profile: CFString {
        switch self {
        case .h264: kVTProfileLevel_H264_Main_AutoLevel
        case .hevc: kVTProfileLevel_HEVC_Main_AutoLevel
        case .hevcMain10: kVTProfileLevel_HEVC_Main10_AutoLevel
        case .hevc444: "HEVC_Main444_AutoLevel" as CFString
        case .hevc444Main10: "HEVC_Main44410_AutoLevel" as CFString
        }
    }

    var hdr: Bool { self == .hevcMain10 || self == .hevc444Main10 }
    var fullChroma: Bool { self == .hevc444 || self == .hevc444Main10 }
    var pixelFormat: OSType {
        switch self {
        case .h264, .hevc: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        case .hevcMain10: kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange
        case .hevc444: kCVPixelFormatType_444YpCbCr8BiPlanarVideoRange
        case .hevc444Main10: kCVPixelFormatType_444YpCbCr10BiPlanarVideoRange
        }
    }

    func isKeyframe(_ first: UInt8) -> Bool {
        self == .h264 ? first & 31 == 5 : (16...21).contains((first >> 1) & 63)
    }

    func parameterSet(
        _ format: CMFormatDescription, index: Int, pointer: UnsafeMutablePointer<UnsafePointer<UInt8>?>?,
        size: UnsafeMutablePointer<Int>?, count: UnsafeMutablePointer<Int>?, header: UnsafeMutablePointer<Int32>?
    ) -> OSStatus {
        switch self {
        case .h264:
            CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                format, parameterSetIndex: index, parameterSetPointerOut: pointer,
                parameterSetSizeOut: size, parameterSetCountOut: count, nalUnitHeaderLengthOut: header
            )
        case .hevc, .hevcMain10, .hevc444, .hevc444Main10:
            CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                format, parameterSetIndex: index, parameterSetPointerOut: pointer,
                parameterSetSizeOut: size, parameterSetCountOut: count, nalUnitHeaderLengthOut: header
            )
        }
    }
}

private struct Options {
    var codec = Codec.h264
    var display = displayID
    var width = 1280
    var height = 720
    var fps = 30
    var frames: Int?
    var bitrateKbps: Int?

    init(_ args: [String]) throws {
        var iter = args.makeIterator()
        var framed = false
        while let flag = iter.next() {
            switch flag {
            case "--framed": framed = true
            case "--codec":
                guard let value = iter.next(), let codec = Codec(rawValue: value) else {
                    throw FixtureError("Unsupported fixture codec")
                }
                self.codec = codec
            case "--display-id", "--width", "--height", "--fps", "--frames", "--bitrate-kbps":
                guard let raw = iter.next(), let value = Int(raw), value > 0 else {
                    throw FixtureError("Missing or invalid value for \(flag)")
                }
                switch flag {
                case "--display-id":
                    guard value == displayID || fixtureVirtualDisplays().contains(where: { $0["id"] as? Int == value })
                    else { throw FixtureError("Invalid fixture display ID") }
                    display = value
                case "--width": width = value
                case "--height": height = value
                case "--fps": fps = value
                case "--frames": frames = value
                case "--bitrate-kbps":
                    guard (100...70_000).contains(value) else { throw FixtureError("Invalid fixture video bitrate") }
                    bitrateKbps = value
                default: break
                }
            default: throw FixtureError("Unexpected option \(flag)")
            }
        }
        guard framed, (64...3840).contains(width), width.isMultiple(of: 2),
              (64...2160).contains(height), height.isMultiple(of: 2), (1...120).contains(fps),
              frames.map({ $0 <= fps * maxSeconds }) ?? true else {
            throw FixtureError("Unsupported fixture framing, frame count, or dimensions")
        }
    }
}

private final class FrameOutput: @unchecked Sendable {
    let ready = DispatchSemaphore(value: 0)
    var status: OSStatus = noErr
    var sample: CMSampleBuffer?
}

private final class Encoder {
    let codec: Codec
    let width: Int
    let height: Int
    let fps: Int
    private let session: VTCompressionSession
    private let pixels: CVPixelBuffer

    init(codec: Codec, width: Int, height: Int, fps: Int, bitrateKbps: Int? = nil) throws {
        self.codec = codec
        self.width = width
        self.height = height
        self.fps = fps
        var image: CVPixelBuffer?
        try check(CVPixelBufferCreate(
            nil, width, height, codec.pixelFormat,
            [kCVPixelBufferIOSurfacePropertiesKey as String: [:]] as CFDictionary, &image
        ), "Allocate synthetic frame")
        guard let image else { throw FixtureError("Missing pixel buffer") }
        pixels = image

        let hardware = codec.hdr || codec.fullChroma ? [kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder as String: true]
            as CFDictionary : nil
        var created: VTCompressionSession?
        try check(VTCompressionSessionCreate(
            allocator: nil, width: Int32(width), height: Int32(height), codecType: codec.type,
            encoderSpecification: hardware, imageBufferAttributes: nil, compressedDataAllocator: nil,
            outputCallback: nil, refcon: nil, compressionSessionOut: &created
        ), "Create \(codec.rawValue) encoder")
        guard let created else { throw FixtureError("Missing VideoToolbox encoder") }
        session = created
        if codec.hdr {
            try check(VTSessionSetProperty(session, key: kVTCompressionPropertyKey_ColorPrimaries,
                                           value: kCVImageBufferColorPrimaries_ITU_R_2020), "Set BT.2020 primaries")
            try check(VTSessionSetProperty(session, key: kVTCompressionPropertyKey_TransferFunction,
                                           value: kCVImageBufferTransferFunction_SMPTE_ST_2084_PQ), "Set PQ transfer")
            try check(VTSessionSetProperty(session, key: kVTCompressionPropertyKey_YCbCrMatrix,
                                           value: kCVImageBufferYCbCrMatrix_ITU_R_2020), "Set BT.2020 matrix")
        }
        try check(VTSessionSetProperty(session, key: kVTCompressionPropertyKey_ProfileLevel, value: codec.profile), "Set profile")
        try check(VTSessionSetProperty(session, key: kVTCompressionPropertyKey_RealTime, value: kCFBooleanTrue), "Enable realtime")
        try check(VTSessionSetProperty(session, key: kVTCompressionPropertyKey_AllowFrameReordering, value: kCFBooleanFalse), "Disable B frames")
        try check(VTSessionSetProperty(session, key: kVTCompressionPropertyKey_ExpectedFrameRate, value: NSNumber(value: fps)), "Set frame rate")
        try check(VTSessionSetProperty(session, key: kVTCompressionPropertyKey_MaxKeyFrameInterval, value: NSNumber(value: fps)), "Set keyframe interval")
        if let bitrateKbps {
            try check(VTSessionSetProperty(session, key: kVTCompressionPropertyKey_AverageBitRate,
                                          value: NSNumber(value: bitrateKbps * 1000)), "Set video bitrate")
        }
        try check(VTCompressionSessionPrepareToEncodeFrames(session), "Prepare encoder")
        if let bitrateKbps {
            var property: Unmanaged<CFNumber>?
            try check(VTSessionCopyProperty(session, key: kVTCompressionPropertyKey_AverageBitRate,
                                            allocator: nil, valueOut: &property), "Read video bitrate")
            var bitsPerSecond: Int64 = 0
            guard let value = property?.takeRetainedValue(),
                  CFNumberGetValue(value, .sInt64Type, &bitsPerSecond),
                  bitsPerSecond == Int64(bitrateKbps) * 1000 else {
                throw FixtureError("VideoToolbox did not keep the requested video bitrate")
            }
        }
    }

    deinit { VTCompressionSessionInvalidate(session) }

    func encode(_ index: Int, force: Bool) throws -> (Data, Bool) {
        try paint(index)
        let properties = force ? [kVTEncodeFrameOptionKey_ForceKeyFrame as String: true] as CFDictionary : nil
        let timestamp = CMTime(value: Int64(index), timescale: Int32(fps))
        let output = FrameOutput()
        try check(VTCompressionSessionEncodeFrame(
            session, imageBuffer: pixels, presentationTimeStamp: timestamp,
            duration: CMTime(value: 1, timescale: Int32(fps)), frameProperties: properties, infoFlagsOut: nil
        ) { status, _, sample in
            output.status = status
            output.sample = sample
            output.ready.signal()
        }, "Submit synthetic frame")
        try check(VTCompressionSessionCompleteFrames(session, untilPresentationTimeStamp: timestamp), "Complete synthetic frame")
        guard output.ready.wait(timeout: .now() + .seconds(2)) == .success else {
            throw FixtureError("Encoded frame timed out")
        }
        try check(output.status, "Encode synthetic frame")
        guard let sample = output.sample else { throw FixtureError("Encoder dropped a synthetic frame") }
        return try accessUnit(sample)
    }

    private func paint(_ index: Int) throws {
        try check(CVPixelBufferLockBaseAddress(pixels, []), "Lock synthetic frame")
        defer { CVPixelBufferUnlockBaseAddress(pixels, []) }
        guard let luma = CVPixelBufferGetBaseAddressOfPlane(pixels, 0),
              let chroma = CVPixelBufferGetBaseAddressOfPlane(pixels, 1) else {
            throw FixtureError("Missing YUV planes")
        }
        let stride = CVPixelBufferGetBytesPerRowOfPlane(pixels, 0)
        let chromaStride = CVPixelBufferGetBytesPerRowOfPlane(pixels, 1)
        let chromaHeight = CVPixelBufferGetHeightOfPlane(pixels, 1)
        let chromaWidth = CVPixelBufferGetWidthOfPlane(pixels, 1)
        guard chromaWidth <= chromaStride / (codec.hdr ? 4 : 2) else {
            throw FixtureError("Invalid stride for the chroma plane")
        }
        let stripe = width / 8
        let position = (index * 8) % (width - stripe)
        if codec.hdr {
            let movingStripe = position..<(position + stripe)
            for y in 0..<height {
                let row = luma.advanced(by: y * stride).assumingMemoryBound(to: UInt16.self)
                for x in 0..<width {
                    let signal = movingStripe.contains(x) ? 820 : y < height / 2 ? 210 : 490
                    row[x] = UInt16(signal << 6)
                }
            }
            for y in 0..<chromaHeight {
                let row = chroma.advanced(by: y * chromaStride).assumingMemoryBound(to: UInt16.self)
                for x in 0..<chromaWidth {
                    row[2*x] = UInt16(codec.fullChroma && x.isMultiple(of: 2) ? 640 : 512) << 6
                    row[2*x+1] = UInt16(codec.fullChroma && y.isMultiple(of: 2) ? 384 : 512) << 6
                }
            }
            return
        }
        for y in 0..<height {
            let row = luma.advanced(by: y * stride)
            memset(row, y < height / 2 ? 45 : 110, stride)
            memset(row.advanced(by: position), 215, stripe)
        }
        for y in 0..<chromaHeight {
            let row = chroma.advanced(by: y * chromaStride).assumingMemoryBound(to: UInt8.self)
            for x in 0..<chromaWidth {
                row[2*x] = codec.fullChroma && x.isMultiple(of: 2) ? 192 : 128
                row[2*x+1] = codec.fullChroma && y.isMultiple(of: 2) ? 64 : 128
            }
        }
    }

    private func accessUnit(_ sample: CMSampleBuffer) throws -> (Data, Bool) {
        guard let block = CMSampleBufferGetDataBuffer(sample),
              let format = CMSampleBufferGetFormatDescription(sample) else {
            throw FixtureError("Missing coded frame")
        }
        let size = CMBlockBufferGetDataLength(block)
        guard size > 0, size <= maxAccessUnit else { throw FixtureError("Invalid coded size") }
        let dimensions = CMVideoFormatDescriptionGetPresentationDimensions(
            format, usePixelAspectRatio: false, useCleanAperture: true
        )
        guard dimensions.width == Double(width), dimensions.height == Double(height) else {
            throw FixtureError("Unexpected visible frame dimensions \(dimensions)")
        }
        var parameterCount = 0
        var header: Int32 = 0
        try check(codec.parameterSet(format, index: 0, pointer: nil, size: nil, count: &parameterCount, header: &header),
                  "Get codec configuration")
        guard (1...4).contains(header), (2...16).contains(parameterCount) else {
            throw FixtureError("Invalid codec configuration")
        }

        var coded = Data(count: size)
        try check(coded.withUnsafeMutableBytes { bytes in
            CMBlockBufferCopyDataBytes(block, atOffset: 0, dataLength: size, destination: bytes.baseAddress!)
        }, "Read coded frame")
        var result = Data()
        var offset = 0
        var keyframe = false
        while offset < size {
            let prefix = Int(header)
            guard size - offset >= prefix else { throw FixtureError("Truncated NAL length") }
            let count = coded[offset..<(offset + prefix)].reduce(0) { ($0 << 8) | Int($1) }
            offset += prefix
            guard count > 0, count <= size - offset else { throw FixtureError("Invalid NAL length") }
            keyframe = keyframe || codec.isKeyframe(coded[offset])
            result.append(contentsOf: startCode)
            result.append(coded[offset..<(offset + count)])
            offset += count
        }
        guard keyframe else { return (result, false) }
        if codec.fullChroma {
            let depth: UInt8 = codec.hdr ? 2 : 0
            guard let atoms = CMFormatDescriptionGetExtension(
                format, extensionKey: kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms
            ) as? [String: Data], let config = atoms["hvcC"], config.count >= 19,
                  config[16] & 3 == 3, config[17] & 7 == depth, config[18] & 7 == depth else {
                throw FixtureError("Unexpected HEVC chroma format or bit depth")
            }
        }
        var configured = Data()
        for index in 0..<parameterCount {
            var bytes: UnsafePointer<UInt8>?
            var size = 0
            try check(codec.parameterSet(format, index: index, pointer: &bytes, size: &size, count: nil, header: nil),
                      "Read codec parameter set")
            guard let bytes, size > 0, size < 4096 else { throw FixtureError("Invalid parameter set") }
            configured.append(contentsOf: startCode)
            configured.append(bytes, count: size)
        }
        configured.append(result)
        return (configured, true)
    }
}

@main
private enum HeadlessCapture {
    static func main() {
        // Also bound native calls and a stalled stdout reader.
        _ = alarm(UInt32(maxSeconds + 5))
        do {
            try run(Array(CommandLine.arguments.dropFirst()))
        } catch {
            let detail = (error as? FixtureError)?.message ?? error.localizedDescription
            FileHandle.standardError.write(Data("HeadlessCapture: \(detail)\n".utf8))
            exit(1)
        }
    }

    static func run(_ args: [String]) throws {
        if let command = args.first, command == "--display-modes" || command == "--display-mode-command" {
            try FixtureDisplayModes.run(args)
            return
        }
        if args == ["--list-displays"] {
            let primary: [String: Any] = ["id": displayID, "width": 1920, "height": 1080, "main": true, "x": 0, "y": 0]
            let bytes = try JSONSerialization.data(withJSONObject: [primary] + fixtureVirtualDisplays())
            print(String(decoding: bytes, as: UTF8.self))
            return
        }
        if args == ["--encoder-capabilities"] {
            let supported = Codec.allCases.filter { codec in
                if codec.hdr && ProcessInfo.processInfo.environment["PIULINK_TEST_HEADLESS_HDR"] != "1" {
                    return false
                }
                if codec.fullChroma && ProcessInfo.processInfo.environment["PIULINK_TEST_HEADLESS_YUV444"] != "1" {
                    return false
                }
                if let encoder = try? Encoder(codec: codec, width: 1280, height: 720, fps: 30),
                   let frame = try? encoder.encode(0, force: true) {
                    return frame.1
                }
                return false
            }
            guard supported.contains(.h264) else { throw FixtureError("No H.264 encoder") }
            var codecs = supported.map(\.rawValue)
            if AV1Fixture.isAvailable() { codecs.append("av1") }
            print(codecs.joined(separator: " "))
            return
        }
        if let codec = args.firstIndex(of: "--codec"), args.indices.contains(codec + 1), args[codec + 1] == "av1" {
            try AV1Fixture.run(args)
            return
        }
        let options = try Options(args)
        if ProcessInfo.processInfo.environment["PIULINK_TEST_PHYSICAL_MODE_STATE"] != nil,
           options.width == 1440, options.height == 900 {
            throw FixtureError("Intentional encoder startup failure")
        }
        if options.display != displayID, options.width == 1440, options.height == 810 {
            throw FixtureError("Intentional virtual encoder startup failure")
        }
        let idr = DispatchSemaphore(value: 0)
        _ = signal(SIGPIPE, SIG_IGN)
        _ = signal(SIGUSR1, SIG_IGN)
        let keyframe = DispatchSource.makeSignalSource(signal: SIGUSR1, queue: .global())
        keyframe.setEventHandler { idr.signal() }
        keyframe.resume()
        defer { keyframe.cancel() }

        let encoder = try Encoder(codec: options.codec, width: options.width, height: options.height,
                                  fps: options.fps, bitrateKbps: options.bitrateKbps)
        let start = DispatchTime.now().uptimeNanoseconds
        let step = 1_000_000_000 / UInt64(options.fps)
        let deadline = start + UInt64(maxSeconds) * 1_000_000_000
        var next = start
        for index in 0..<(options.frames ?? options.fps * maxSeconds) {
            guard DispatchTime.now().uptimeNanoseconds < deadline else { break }
            let requested = idr.wait(timeout: .now()) == .success
            let forced = index % options.fps == 0 || requested
            let (frame, isKeyframe) = try encoder.encode(index, force: forced)
            guard (!forced || isKeyframe), frame.count <= maxAccessUnit else {
                throw FixtureError("Invalid encoded access unit")
            }
            var length = UInt32(frame.count).bigEndian
            var wire = Data(bytes: &length, count: 4)
            wire.append(frame)
            try FileHandle.standardOutput.write(contentsOf: wire)
            next += step
            let now = DispatchTime.now().uptimeNanoseconds
            if next > now {
                Thread.sleep(forTimeInterval: Double(next - now) / 1_000_000_000)
            } else {
                next = now
            }
        }
    }
}
