import AppKit
import CoreGraphics
import CoreMedia
import Darwin
import Foundation
@preconcurrency import ScreenCaptureKit
import UniformTypeIdentifiers
import VideoToolbox

struct CaptureFailure: LocalizedError {
    let message: String
    var errorDescription: String? { message }

    init(_ message: String) {
        self.message = message
    }
}

private enum Codec: String {
    case h264
    case av1
    case hevc
    case hevcMain10 = "hevc-main10"
    case hevc444 = "hevc-444"
    case hevc444Main10 = "hevc-444-main10"

    var type: CMVideoCodecType {
        switch self {
        case .h264: kCMVideoCodecType_H264
        case .av1: kCMVideoCodecType_AV1
        case .hevc, .hevcMain10, .hevc444, .hevc444Main10: kCMVideoCodecType_HEVC
        }
    }

    var profile: CFString {
        switch self {
        case .h264: kVTProfileLevel_H264_Main_AutoLevel
        case .av1: "" as CFString
        case .hevc: kVTProfileLevel_HEVC_Main_AutoLevel
        case .hevcMain10: kVTProfileLevel_HEVC_Main10_AutoLevel
        // These VideoToolbox profile names are not declared by the public SDK.
        // Only offer them after encoding a frame and checking its format description.
        case .hevc444: "HEVC_Main444_AutoLevel" as CFString
        case .hevc444Main10: "HEVC_Main44410_AutoLevel" as CFString
        }
    }

    var hdr: Bool { self == .hevcMain10 || self == .hevc444Main10 }
    var fullChroma: Bool { self == .hevc444 || self == .hevc444Main10 }

    static var supportsHDRCapture: Bool {
        #if arch(arm64)
        if #available(macOS 15.0, *) { return true }
        #endif
        return false
    }

    var pixelFormat: OSType {
        switch self {
        case .h264, .hevc, .av1: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        case .hevcMain10: kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange
        case .hevc444: kCVPixelFormatType_444YpCbCr8BiPlanarVideoRange
        case .hevc444Main10: kCVPixelFormatType_444YpCbCr10BiPlanarVideoRange
        }
    }

    var capturePixelFormat: OSType {
        switch self {
        case .hevc444: kCVPixelFormatType_32BGRA
        case .hevc444Main10: kCVPixelFormatType_ARGB2101010LEPacked
        default: pixelFormat
        }
    }

    var encoderSpecification: CFDictionary? {
        [kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder as String: true] as CFDictionary
    }

    var imageBufferAttributes: CFDictionary? {
        hdr || fullChroma ? [kCVPixelBufferPixelFormatTypeKey as String: pixelFormat] as CFDictionary : nil
    }

    var primaries: CFString { hdr ? kCVImageBufferColorPrimaries_ITU_R_2020 : kCVImageBufferColorPrimaries_ITU_R_709_2 }
    var transfer: CFString { hdr ? kCVImageBufferTransferFunction_SMPTE_ST_2084_PQ : kCVImageBufferTransferFunction_ITU_R_709_2 }
    var matrix: CFString { hdr ? kCVImageBufferYCbCrMatrix_ITU_R_2020 : kCVImageBufferYCbCrMatrix_ITU_R_709_2 }

    func configureProfile(_ encoder: VTCompressionSession) throws {
        if self != .av1 {
            try setEncoderProperty(encoder, kVTCompressionPropertyKey_ProfileLevel, profile)
        }
        if hdr || fullChroma {
            try setEncoderProperty(encoder, kVTCompressionPropertyKey_ColorPrimaries, primaries)
            try setEncoderProperty(encoder, kVTCompressionPropertyKey_TransferFunction, transfer)
            try setEncoderProperty(encoder, kVTCompressionPropertyKey_YCbCrMatrix, matrix)
        }
    }

    func matchesChroma(_ description: CMFormatDescription) -> Bool {
        guard let atoms = CMFormatDescriptionGetExtension(
            description, extensionKey: kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms
        ) as? [String: Data], let config = atoms["hvcC"], config.count >= 19 else { return false }
        // HEVCDecoderConfigurationRecord carries chroma_format_idc and both bit depths.
        let depth: UInt8 = hdr ? 2 : 0
        return config[16] & 3 == 3 && config[17] & 7 == depth && config[18] & 7 == depth
    }

    func isRandomAccess(_ firstByte: UInt8) -> Bool {
        switch self {
        case .h264: firstByte & 0x1f == 5
        case .av1: false
        case .hevc, .hevcMain10, .hevc444, .hevc444Main10: (16...21).contains((firstByte >> 1) & 0x3f)
        }
    }
}

private final class FullChromaInput {
    private let transfer: VTPixelTransferSession
    private let pool: CVPixelBufferPool
    private let codec: Codec

    init(_ codec: Codec, width: Int, height: Int) throws {
        self.codec = codec
        var session: VTPixelTransferSession?
        let status = VTPixelTransferSessionCreate(allocator: nil, pixelTransferSessionOut: &session)
        guard status == noErr, let session else {
            throw CaptureFailure("Unable to create a full-chroma pixel converter (\(status)).")
        }
        var buffers: CVPixelBufferPool?
        let attributes = [
            kCVPixelBufferWidthKey as String: width,
            kCVPixelBufferHeightKey as String: height,
            kCVPixelBufferPixelFormatTypeKey as String: codec.pixelFormat,
            kCVPixelBufferIOSurfacePropertiesKey as String: [:],
        ] as [String: Any]
        let allocation = CVPixelBufferPoolCreate(nil, nil, attributes as CFDictionary, &buffers)
        guard allocation == noErr, let buffers else {
            throw CaptureFailure("Unable to create full-chroma pixel buffers (\(allocation)).")
        }
        for (key, value) in [
            (kVTPixelTransferPropertyKey_DestinationColorPrimaries, codec.primaries),
            (kVTPixelTransferPropertyKey_DestinationTransferFunction, codec.transfer),
            (kVTPixelTransferPropertyKey_DestinationYCbCrMatrix, codec.matrix),
        ] {
            let result = VTSessionSetProperty(session, key: key, value: value)
            guard result == noErr else {
                throw CaptureFailure("Unable to configure the full-chroma converter (\(result)).")
            }
        }
        transfer = session
        pool = buffers
    }

    func convert(_ image: CVPixelBuffer) throws -> CVPixelBuffer {
        guard CVPixelBufferGetPixelFormatType(image) == codec.capturePixelFormat else {
            throw CaptureFailure("ScreenCaptureKit did not produce the required RGB input for 4:4:4 capture.")
        }
        var converted: CVPixelBuffer?
        let allocation = CVPixelBufferPoolCreatePixelBuffer(nil, pool, &converted)
        guard allocation == noErr, let converted else {
            throw CaptureFailure("Unable to allocate a full-chroma frame (\(allocation)).")
        }
        let result = VTPixelTransferSessionTransferImage(transfer, from: image, to: converted)
        guard result == noErr else {
            throw CaptureFailure("Unable to convert RGB to full-chroma video (\(result)).")
        }
        return converted
    }
}

private func setEncoderProperty(_ encoder: VTCompressionSession, _ key: CFString, _ value: CFTypeRef) throws {
    let status = VTSessionSetProperty(encoder, key: key, value: value)
    guard status == noErr else {
        throw CaptureFailure("VideoToolbox rejected \(key) (\(status)).")
    }
}

private final class ChromaProbeResult: @unchecked Sendable {
    let ready = DispatchSemaphore(value: 0)
    var matches = false
}

private struct Options {
    var width: Int?
    var height: Int?
    var fps = 30
    var bitrateKbps: Int?
    var codec = Codec.h264
    var frames: Int?
    var displayID: CGDirectDisplayID?
    var framed = false
    var requestAccess = false
    var showsCursor = true

    static let usage = """
    Usage: piulink-mac-capture [--display-id ID] [--width WIDTH --height HEIGHT]
                               [--fps FPS] [--bitrate-kbps KBPS] [--frames COUNT]
                               [--codec CODEC] [--framed] [--request-access]
                               [--hide-cursor | --show-cursor]
    Writes H.264/HEVC Annex-B or AV1 low-overhead OBUs to stdout. With --framed,
    prefixes each access unit with its four-byte big-endian byte count.
    Use --encoder-capabilities, --list-displays or --display-diagnostics to query the host without starting capture.
    Use --display-modes ID to query desktop modes or --display-mode-command for a Host-owned mode lease.
    Use --application-cover /absolute/path/Application.app to write the app icon as a cover PNG.
    """

    init(arguments: [String]) throws {
        var remaining = arguments.makeIterator()
        while let option = remaining.next() {
            switch option {
            case "--framed":
                framed = true
            case "--request-access":
                requestAccess = true
            case "--hide-cursor":
                showsCursor = false
            case "--show-cursor":
                showsCursor = true
            case "--codec":
                guard let value = remaining.next(), let selected = Codec(rawValue: value) else {
                    throw CaptureFailure("Codec must be h264, hevc, hevc-main10, hevc-444, hevc-444-main10, or av1.")
                }
                codec = selected
            default:
                guard ["--width", "--height", "--fps", "--bitrate-kbps", "--frames", "--display-id"].contains(option),
                    let argument = remaining.next(), let value = Int(argument), value > 0 else {
                    throw CaptureFailure("Invalid option or value: \(option)\n\(Self.usage)")
                }
                switch option {
                case "--width": width = value
                case "--height": height = value
                case "--fps": fps = value
                case "--bitrate-kbps":
                    guard (100...70_000).contains(value) else {
                        throw CaptureFailure("Video bitrate must be between 100 and 70000 kbps.")
                    }
                    bitrateKbps = value
                case "--frames": frames = value
                case "--display-id":
                    guard let id = CGDirectDisplayID(exactly: value) else {
                        throw CaptureFailure("The display ID is out of range.")
                    }
                    displayID = id
                default: break
                }
            }
        }
        guard (width == nil) == (height == nil) else {
            throw CaptureFailure("Specify both --width and --height, or omit both.")
        }
        if let width, let height {
            try Self.validateSize(width: width, height: height)
        }
        guard fps <= 240 else { throw CaptureFailure("Frame rate must be between 1 and 240.") }
    }

    static func validateSize(width: Int, height: Int) throws {
        guard (2...8192).contains(width), (2...8192).contains(height),
            width.isMultiple(of: 2), height.isMultiple(of: 2) else {
            throw CaptureFailure("Frame dimensions must be even and between 2 and 8192.")
        }
    }
}

func captureBitrateBps(width: Int, height: Int, fps: Int, kilobits: Int? = nil) -> Int {
    if let kilobits { return kilobits * 1000 }
    return min(70_000_000, max(750_000, width * height * fps / 9))
}

private func writeAccessUnit(_ accessUnit: Data, framed: Bool) throws {
    if framed {
        guard let size = UInt32(exactly: accessUnit.count) else {
            throw CaptureFailure("An encoded access unit exceeded the framing limit.")
        }
        var networkSize = size.bigEndian
        var message = Data(bytes: &networkSize, count: MemoryLayout<UInt32>.size)
        message.append(accessUnit)
        try FileHandle.standardOutput.write(contentsOf: message)
    } else {
        try FileHandle.standardOutput.write(contentsOf: accessUnit)
    }
}

@available(macOS 13.0, *)
private final class CaptureOutput: NSObject, SCStreamOutput, SCStreamDelegate, @unchecked Sendable {
    private let chromaInput: FullChromaInput?
    private let dimensions: CGSize
    private let frameLimit: Int?
    private let framed: Bool
    private let codec: Codec
    private let completion: AsyncStream<Void>.Continuation
    private let lock = NSLock()
    private var session: VTCompressionSession?
    #if PIULINK_AV1
    private var av1Encoder: Av1Encoder?
    #endif
    // Capture callbacks and the timer share the same serial queue.
    private var idleTimer: DispatchSourceTimer?
    private var lastImage: CVPixelBuffer?
    private var lastSourceTime = CMTime.invalid
    private var sourceArrival: UInt64 = 0
    private var lastSubmission: UInt64 = 0
    private var lastPresentation = CMTime.invalid
    private var submitted = 0
    private var failure: CaptureFailure?
    // A new source must begin with a decodable frame, including when the host
    // stages it before switching the source of an established stream.
    private var needsKeyframe = true

    init(
        width: Int, height: Int, fps: Int, bitrate: Int, frameLimit: Int?, framed: Bool, codec: Codec,
        completion: AsyncStream<Void>.Continuation
    ) throws {
        dimensions = CGSize(width: width, height: height)
        self.frameLimit = frameLimit
        self.framed = framed
        self.codec = codec
        self.completion = completion
        chromaInput = codec.fullChroma ? try FullChromaInput(codec, width: width, height: height) : nil
        super.init()

        if codec == .av1 {
            #if PIULINK_AV1
            av1Encoder = try Av1Encoder(width: width, height: height, fps: fps, bitrate: bitrate)
            return
            #else
            throw CaptureFailure("This capture helper was built without SVT-AV1.")
            #endif
        }

        var encoder: VTCompressionSession?
        let status = VTCompressionSessionCreate(
            allocator: nil, width: Int32(width), height: Int32(height), codecType: codec.type,
            encoderSpecification: codec.encoderSpecification, imageBufferAttributes: codec.imageBufferAttributes,
            compressedDataAllocator: nil,
            outputCallback: { refcon, _, status, _, sample in
                guard let refcon else { return }
                let output = Unmanaged<CaptureOutput>.fromOpaque(refcon).takeUnretainedValue()
                output.writeEncodedFrame(status: status, sample: sample)
            }, refcon: Unmanaged.passUnretained(self).toOpaque(), compressionSessionOut: &encoder
        )
        guard status == noErr, let encoder else {
            throw CaptureFailure("Unable to create a VideoToolbox \(codec.rawValue) encoder (\(status)).")
        }

        do {
            try setEncoderProperty(encoder, kVTCompressionPropertyKey_RealTime, kCFBooleanTrue)
            try setEncoderProperty(encoder, kVTCompressionPropertyKey_AllowFrameReordering, kCFBooleanFalse)
            _ = VTSessionSetProperty(encoder, key: kVTCompressionPropertyKey_MaxFrameDelayCount, value: NSNumber(value: 0))
            try setEncoderProperty(encoder, kVTCompressionPropertyKey_ExpectedFrameRate, NSNumber(value: fps))
            try setEncoderProperty(encoder, kVTCompressionPropertyKey_MaxKeyFrameInterval, NSNumber(value: fps * 2))
            try setEncoderProperty(encoder, kVTCompressionPropertyKey_AverageBitRate, NSNumber(value: bitrate))
            let bytesPerSecond = max(bitrate / 8, 125_000)
            let dataRateLimits: [NSNumber] = [NSNumber(value: bytesPerSecond * 3 / 2), NSNumber(value: 1)]
            _ = VTSessionSetProperty(encoder, key: kVTCompressionPropertyKey_DataRateLimits, value: dataRateLimits as CFArray)
            try codec.configureProfile(encoder)
            let preparation = VTCompressionSessionPrepareToEncodeFrames(encoder)
            guard preparation == noErr else {
                throw CaptureFailure("Unable to prepare the VideoToolbox encoder (\(preparation)).")
            }
        } catch {
            VTCompressionSessionInvalidate(encoder)
            throw error
        }
        session = encoder
    }

    func requestKeyframe() {
        lock.lock()
        needsKeyframe = true
        lock.unlock()
    }

    private func consumeKeyframeRequest() -> Bool {
        lock.lock()
        defer { lock.unlock() }
        let requested = needsKeyframe
        needsKeyframe = false
        return requested
    }

    private func nextFrameProperties() -> CFDictionary? {
        guard consumeKeyframeRequest() else { return nil }
        return [kVTEncodeFrameOptionKey_ForceKeyFrame as String: true] as CFDictionary
    }

    private func frameSubmitted() {
        submitted += 1
        if submitted == frameLimit { completion.yield(()) }
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer sample: CMSampleBuffer, of type: SCStreamOutputType) {
        guard type == .screen else { return }
        guard let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false)
                as? [[SCStreamFrameInfo: Any]], let raw = attachments.first?[.status] as? Int,
              let status = SCFrameStatus(rawValue: raw) else { lastImage = nil; return }
        if status == .idle { return }
        guard status == .complete, let image = CMSampleBufferGetImageBuffer(sample) else {
            lastImage = nil
            return
        }
        submitSource(image, pts: CMSampleBufferGetPresentationTimeStamp(sample), duration: CMSampleBufferGetDuration(sample))
    }

    func submitSource(_ image: CVPixelBuffer, pts: CMTime, duration: CMTime) {
        lastImage = image
        sourceArrival = DispatchTime.now().uptimeNanoseconds
        lastSourceTime = pts
        encode(image, pts: pts, duration: duration)
    }

    func startIdleRefresh(on queue: DispatchQueue) {
        let timer = DispatchSource.makeTimerSource(queue: queue)
        timer.schedule(deadline: .now() + .seconds(2), repeating: .seconds(2))
        timer.setEventHandler { [weak self] in
            guard let self, let image = self.lastImage, self.lastSourceTime.isNumeric else { return }
            let now = DispatchTime.now().uptimeNanoseconds
            guard now - self.lastSubmission >= 2_000_000_000 else { return }
            let elapsed = CMTime(value: Int64(now - self.sourceArrival), timescale: 1_000_000_000)
            self.encode(image, pts: CMTimeAdd(self.lastSourceTime, elapsed), duration: .invalid)
        }
        idleTimer = timer
        timer.resume()
    }

    private func encode(_ image: CVPixelBuffer, pts: CMTime, duration: CMTime) {
        guard pts.isNumeric, !lastPresentation.isNumeric || CMTimeCompare(pts, lastPresentation) > 0 else { return }
        lastPresentation = pts
        lastSubmission = DispatchTime.now().uptimeNanoseconds
        guard frameLimit.map({ submitted < $0 }) ?? true else { return }
        #if PIULINK_AV1
        if let av1Encoder {
            do {
                let unit = try av1Encoder.encode(image, keyframe: consumeKeyframeRequest())
                try writeAccessUnit(unit, framed: framed)
                frameSubmitted()
            } catch {
                fail(error.localizedDescription)
            }
            return
        }
        #endif
        guard let encoder = session else { return }
        let encoderInput: CVPixelBuffer
        do {
            if codec.hdr && !hasHDRInput(image) {
                throw CaptureFailure("ScreenCaptureKit did not provide 10-bit BT.2020 PQ video.")
            }
            encoderInput = try chromaInput?.convert(image) ?? image
        } catch {
            fail(error.localizedDescription)
            return
        }
        let statusCode = VTCompressionSessionEncodeFrame(
            encoder, imageBuffer: encoderInput, presentationTimeStamp: pts,
            duration: duration, frameProperties: nextFrameProperties(), sourceFrameRefcon: nil,
            infoFlagsOut: nil
        )
        guard statusCode == noErr else {
            fail("VideoToolbox could not encode a screen frame (\(statusCode)).")
            return
        }
        frameSubmitted()
    }

    private func hasHDRInput(_ image: CVImageBuffer) -> Bool {
        guard CVPixelBufferGetPixelFormatType(image) == codec.capturePixelFormat else { return false }
        if codec.fullChroma,
           CVImageBufferGetColorSpace(image)?.takeUnretainedValue().name == CGColorSpace.itur_2100_PQ { return true }
        let taggedPQ = (CVBufferCopyAttachment(image, kCVImageBufferColorPrimariesKey, nil) as? String) == kCVImageBufferColorPrimaries_ITU_R_2020 as String
            && (CVBufferCopyAttachment(image, kCVImageBufferTransferFunctionKey, nil) as? String) == kCVImageBufferTransferFunction_SMPTE_ST_2084_PQ as String
        return taggedPQ && (codec.fullChroma ||
            (CVBufferCopyAttachment(image, kCVImageBufferYCbCrMatrixKey, nil) as? String) == kCVImageBufferYCbCrMatrix_ITU_R_2020 as String)
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        fail("ScreenCaptureKit stopped: \(error.localizedDescription)")
    }

    func finish() throws {
        idleTimer?.cancel()
        idleTimer = nil
        lastImage = nil
        #if PIULINK_AV1
        if let encoder = av1Encoder {
            av1Encoder = nil
            do {
                try encoder.finish { try writeAccessUnit($0, framed: framed) }
            } catch {
                fail(error.localizedDescription)
            }
        }
        #endif
        if let encoder = session {
            let status = VTCompressionSessionCompleteFrames(encoder, untilPresentationTimeStamp: .invalid)
            VTCompressionSessionInvalidate(encoder)
            session = nil
            if status != noErr { fail("VideoToolbox could not finish encoding (\(status)).") }
        }

        lock.lock()
        defer { lock.unlock() }
        if let failure { throw failure }
    }

    private func fail(_ message: String) {
        lock.lock()
        if failure == nil { failure = CaptureFailure(message) }
        lock.unlock()
        completion.yield(())
    }

    private func writeEncodedFrame(status: OSStatus, sample: CMSampleBuffer?) {
        guard status == noErr else {
            fail("VideoToolbox returned an encoding error (\(status)).")
            return
        }
        guard let sample, CMSampleBufferDataIsReady(sample) else { return }
        do {
            let accessUnit = try annexB(sample)
            lock.lock()
            defer { lock.unlock() }
            guard failure == nil else { return }
            try writeAccessUnit(accessUnit, framed: framed)
        } catch {
            fail("Unable to write the encoded frame: \(error.localizedDescription)")
        }
    }

    private func parameterSet(
        _ description: CMFormatDescription, index: Int,
        pointer: UnsafeMutablePointer<UnsafePointer<UInt8>?>?, size: UnsafeMutablePointer<Int>?,
        count: UnsafeMutablePointer<Int>?, length: UnsafeMutablePointer<Int32>?
    ) -> OSStatus {
        switch codec {
        case .av1:
            kCMFormatDescriptionError_InvalidParameter
        case .h264:
            CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                description, parameterSetIndex: index, parameterSetPointerOut: pointer, parameterSetSizeOut: size,
                parameterSetCountOut: count, nalUnitHeaderLengthOut: length
            )
        case .hevc, .hevcMain10, .hevc444, .hevc444Main10:
            CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                description, parameterSetIndex: index, parameterSetPointerOut: pointer, parameterSetSizeOut: size,
                parameterSetCountOut: count, nalUnitHeaderLengthOut: length
            )
        }
    }

    private func annexB(_ sample: CMSampleBuffer) throws -> Data {
        guard let block = CMSampleBufferGetDataBuffer(sample),
            let description = CMSampleBufferGetFormatDescription(sample) else {
            throw CaptureFailure("VideoToolbox returned a frame without compressed video data.")
        }
        var parameterCount = 0
        var nalLengthBytes: Int32 = 0
        guard parameterSet(
            description, index: 0, pointer: nil, size: nil,
            count: &parameterCount, length: &nalLengthBytes
        ) == noErr, (1...4).contains(nalLengthBytes) else {
            throw CaptureFailure("Unable to read the video format description.")
        }

        let size = CMBlockBufferGetDataLength(block)
        guard size > 0 else { throw CaptureFailure("VideoToolbox returned an empty access unit.") }
        var payload = Data(count: size)
        let copyStatus = payload.withUnsafeMutableBytes { bytes in
            CMBlockBufferCopyDataBytes(block, atOffset: 0, dataLength: size, destination: bytes.baseAddress!)
        }
        guard copyStatus == noErr else {
            throw CaptureFailure("Unable to read an encoded video access unit (\(copyStatus)).")
        }

        let prefix: [UInt8] = [0, 0, 0, 1]
        var result = Data()
        let lengthSize = Int(nalLengthBytes)
        var offset = 0
        var idr = false
        while offset < payload.count {
            guard payload.count - offset >= lengthSize else {
                throw CaptureFailure("An encoded video unit has an incomplete length.")
            }
            let length = payload[offset..<(offset + lengthSize)].reduce(0) { ($0 << 8) | Int($1) }
            offset += lengthSize
            guard length > 0, payload.count - offset >= length else {
                throw CaptureFailure("An encoded video NAL unit has an invalid size.")
            }
            idr = idr || codec.isRandomAccess(payload[offset])
            result.append(contentsOf: prefix)
            result.append(payload[offset..<(offset + length)])
            offset += length
        }

        guard idr else { return result }
        if codec.fullChroma && !codec.matchesChroma(description) {
            throw CaptureFailure("VideoToolbox did not encode the negotiated 4:4:4 format.")
        }
        let visibleDimensions = CMVideoFormatDescriptionGetPresentationDimensions(
            description, usePixelAspectRatio: false, useCleanAperture: true
        )
        guard visibleDimensions == dimensions else {
            throw CaptureFailure("VideoToolbox returned \(visibleDimensions) instead of \(dimensions).")
        }
        var withParameters = Data()
        for index in 0..<parameterCount {
            var bytes: UnsafePointer<UInt8>?
            var count = 0
            guard parameterSet(
                description, index: index, pointer: &bytes, size: &count,
                count: nil, length: nil
            ) == noErr, let bytes, count > 0 else {
                throw CaptureFailure("Unable to read a video parameter set.")
            }
            withParameters.append(contentsOf: prefix)
            withParameters.append(bytes, count: count)
        }
        withParameters.append(result)
        return withParameters
    }
}

private enum DisplayModes {
    struct Mode: Encodable, Equatable {
        let id: Int32
        let width: Int
        let height: Int
        let pixelWidth: Int
        let pixelHeight: Int
        let refreshRate: Double?

        init(_ mode: CGDisplayMode) {
            id = mode.ioDisplayModeID
            width = mode.width
            height = mode.height
            pixelWidth = mode.pixelWidth
            pixelHeight = mode.pixelHeight
            let refresh = mode.refreshRate
            refreshRate = refresh.isFinite && refresh > 0 ? refresh : nil
        }

        private enum CodingKeys: String, CodingKey {
            case id, width, height, pixelWidth, pixelHeight, refreshRate
        }

        func encode(to encoder: Encoder) throws {
            var fields = encoder.container(keyedBy: CodingKeys.self)
            try fields.encode(id, forKey: .id)
            try fields.encode(width, forKey: .width)
            try fields.encode(height, forKey: .height)
            try fields.encode(pixelWidth, forKey: .pixelWidth)
            try fields.encode(pixelHeight, forKey: .pixelHeight)
            try fields.encode(refreshRate, forKey: .refreshRate)
        }
    }

    private struct Catalog: Encodable {
        let displayId: CGDirectDisplayID
        let current: Mode
        let modes: [Mode]
    }

    private struct Request: Decodable {
        let displayId: CGDirectDisplayID
        let expectedCurrentId: Int32
        let modeId: Int32
    }

    private struct Applied: Encodable {
        let status = "ready"
        let displayId: CGDirectDisplayID
        let previous: Mode
        let current: Mode
    }

    private struct Rejected: Encodable {
        let status = "error"
        let error: String
    }

    enum Failure: String, LocalizedError {
        case outputsChanged = "outputs_changed"
        case outputProtected = "output_protected"
        case unavailable = "display_mode_unavailable"
        case restorePending = "output_restore_pending"

        var errorDescription: String? { rawValue }
    }

    private static func ownerIsOnConsole() -> Bool {
        guard let session = CGSessionCopyCurrentDictionary() as? [String: Any],
              session[kCGSessionOnConsoleKey as String] as? Bool == true,
              session[kCGSessionLoginDoneKey as String] as? Bool == true,
              session[kCGSessionUserIDKey as String] as? UInt32 == geteuid() else { return false }
        if let locked = session["CGSSessionScreenIsLocked"] {
            return locked as? Bool == false
        }
        return true
    }

    private static func eligible(_ display: CGDirectDisplayID) throws {
        guard ownerIsOnConsole(), CGDisplayIsInMirrorSet(display) == 0 else {
            throw Failure.outputProtected
        }
        guard display != 0, CGDisplayIsActive(display) != 0, CGDisplayIsAsleep(display) == 0 else {
            throw Failure.outputsChanged
        }
    }

    private static func observed(_ display: CGDirectDisplayID) -> CGDisplayMode? {
        guard (try? eligible(display)) != nil else { return nil }
        return CGDisplayCopyDisplayMode(display)
    }

    private static func modes(_ display: CGDirectDisplayID) throws -> (CGDisplayMode, [CGDisplayMode]) {
        try eligible(display)
        guard let current = CGDisplayCopyDisplayMode(display),
              let choices = CGDisplayCopyAllDisplayModes(display, nil) as? [CGDisplayMode],
              current.isUsableForDesktopGUI() else { throw Failure.unavailable }
        // IDs are used for compare-and-set and must name one unambiguous mode.
        let grouped = Dictionary(grouping: [current] + choices.filter { $0.isUsableForDesktopGUI() },
                                 by: \.ioDisplayModeID)
        let available = grouped.values.compactMap { entries -> CGDisplayMode? in
            guard let first = entries.first, entries.dropFirst().allSatisfy({ Mode($0) == Mode(first) }) else {
                return nil
            }
            return first
        }.sorted { $0.ioDisplayModeID < $1.ioDisplayModeID }
        guard available.count <= 128, available.contains(where: { $0.ioDisplayModeID == current.ioDisplayModeID }) else {
            throw Failure.unavailable
        }
        return (current, available)
    }

    static func list(_ display: CGDirectDisplayID) throws {
        let (current, available) = try modes(display)
        try write(Catalog(displayId: display, current: Mode(current), modes: available.map(Mode.init)))
    }

    private static func configure(_ display: CGDirectDisplayID, mode: CGDisplayMode, expected: Mode) -> Bool {
        guard observed(display).map(Mode.init) == expected else { return false }
        var transaction: CGDisplayConfigRef?
        guard CGBeginDisplayConfiguration(&transaction) == .success, let transaction else { return false }
        guard CGConfigureDisplayWithDisplayMode(transaction, display, mode, nil) == .success,
              observed(display).map(Mode.init) == expected else {
            CGCancelDisplayConfiguration(transaction)
            return false
        }
        // The WindowServer reverts this application's temporary changes on exit.
        return CGCompleteDisplayConfiguration(transaction, .forAppOnly) == .success
    }

    private static func waitForMode(_ display: CGDirectDisplayID, _ expected: Mode) -> Bool {
        let deadline = ProcessInfo.processInfo.systemUptime + 0.5
        repeat {
            if observed(display).map(Mode.init) == expected { return true }
            Thread.sleep(forTimeInterval: 0.025)
        } while ProcessInfo.processInfo.systemUptime < deadline
        return false
    }

    // Keep the previous lease state on a failed update. A failed rollback
    // terminates the helper so the system can release its app-only settings.
    static func commit<Value: Equatable>(
        previous: Value, target: Value, apply: () -> Bool,
        confirm: (Value) -> Bool, rollback: () -> Bool
    ) throws {
        if previous == target { return }
        guard apply() else {
            throw confirm(previous) ? Failure.unavailable : Failure.outputsChanged
        }
        if confirm(target) { return }
        if confirm(previous) { throw Failure.unavailable }
        guard rollback(), confirm(previous) else { throw Failure.restorePending }
        throw Failure.unavailable
    }

    private static func apply(_ request: Request) throws -> Applied {
        let (previous, available) = try modes(request.displayId)
        let old = Mode(previous)
        guard old.id == request.expectedCurrentId else { throw Failure.outputsChanged }
        guard let target = available.first(where: { $0.ioDisplayModeID == request.modeId }) else {
            throw Failure.unavailable
        }
        let next = Mode(target)
        try commit(
            previous: old, target: next,
            apply: { configure(request.displayId, mode: target, expected: old) },
            confirm: { waitForMode(request.displayId, $0) },
            rollback: {
                guard let observed = observed(request.displayId).map(Mode.init) else { return false }
                return configure(request.displayId, mode: previous, expected: observed)
            }
        )
        return Applied(displayId: request.displayId, previous: old, current: next)
    }

    static func serve() throws {
        var status = stat()
        guard fstat(STDIN_FILENO, &status) == 0, (status.st_mode & mode_t(S_IFMT)) == mode_t(S_IFIFO) else {
            throw CaptureFailure("Display mode commands require a Host stdin pipe.")
        }
        _ = signal(SIGPIPE, SIG_IGN)
        var line = Data()
        var input = [UInt8](repeating: 0, count: 256)
        while true {
            let count = input.withUnsafeMutableBytes { read(STDIN_FILENO, $0.baseAddress, $0.count) }
            if count == 0 { return }
            if count < 0 && errno == EINTR { continue }
            guard count > 0 else { throw CaptureFailure("Display mode command pipe failed.") }
            for byte in input.prefix(count) {
                if byte != 10 {
                    guard line.count < 512 else { throw CaptureFailure("Display mode command exceeded its size limit.") }
                    line.append(byte)
                    continue
                }
                do {
                    guard let request = try? JSONDecoder().decode(Request.self, from: line),
                          request.displayId != 0 else { throw Failure.unavailable }
                    try write(apply(request))
                } catch let failure as Failure {
                    try write(Rejected(error: failure.rawValue))
                    if failure == .restorePending { return }
                }
                line.removeAll(keepingCapacity: true)
            }
        }
    }

    private static func write(_ value: some Encodable) throws {
        var output = try JSONEncoder().encode(value)
        output.append(10)
        try FileHandle.standardOutput.write(contentsOf: output)
    }
}

@main
private struct Capture {
    static func main() async {
        let arguments = Array(CommandLine.arguments.dropFirst())
        do {
            if arguments == ["--help"] {
                print(Options.usage)
                return
            }
            guard #available(macOS 13.0, *) else {
                throw CaptureFailure("Screen capture requires macOS 13 or newer.")
            }
            if arguments == ["--encoder-capabilities"] {
                var supported: [Codec] = [.h264]
                if supportsEncoder(.hevc) { supported.append(.hevc) }
                if Codec.supportsHDRCapture && supportsEncoder(.hevcMain10) { supported.append(.hevcMain10) }
                if supportsEncoder(.hevc444) { supported.append(.hevc444) }
                if Codec.supportsHDRCapture && supportsEncoder(.hevc444Main10) { supported.append(.hevc444Main10) }
                #if PIULINK_AV1
                if supportsEncoder(.av1) || Av1Encoder.supportsCapture() { supported.append(.av1) }
                #else
                if supportsEncoder(.av1) { supported.append(.av1) }
                #endif
                print(supported.map(\.rawValue).joined(separator: " "))
                return
            }
            if arguments == ["--list-displays"] {
                try writeJson(activeDisplays())
                return
            }
            if arguments == ["--display-diagnostics"] {
                let result = DisplayDiagnostics(activeDisplays: try activeDisplays().count,
                                                screenCaptureAllowed: CGPreflightScreenCaptureAccess())
                try writeJson(result)
                return
            }
            if arguments == ["--screen-access"] || arguments == ["--screen-access-request"] {
                let allowed = CGPreflightScreenCaptureAccess()
                    || (arguments == ["--screen-access-request"] && CGRequestScreenCaptureAccess())
                print(allowed)
                return
            }
            if arguments.count == 2, arguments[0] == "--display-modes",
               let display = CGDirectDisplayID(arguments[1]), display != 0 {
                try DisplayModes.list(display)
                return
            }
            if arguments == ["--display-mode-command"] {
                try DisplayModes.serve()
                return
            }
            if arguments.count == 2, arguments[0] == "--application-cover" {
                try renderApplicationCover(arguments[1])
                return
            }
            #if PIULINK_AV1
            if arguments.first == "--av1-fixture",
               ProcessInfo.processInfo.environment["PIULINK_TEST_HEADLESS_AV1"] == "1" {
                let options = try Options(arguments: Array(arguments.dropFirst()))
                guard options.codec == .av1, let width = options.width, let height = options.height else {
                    throw CaptureFailure("The AV1 fixture requires dimensions and --codec av1.")
                }
                try Av1Encoder.runFixture(
                    width: width, height: height, fps: options.fps,
                    bitrate: captureBitrateBps(width: width, height: height, fps: options.fps, kilobits: options.bitrateKbps),
                    frames: options.frames ?? options.fps * 120
                ) {
                    try writeAccessUnit($0, framed: options.framed)
                }
                return
            }
            #endif
            try await run(Options(arguments: arguments))
        } catch {
            FileHandle.standardError.write(Data(("PiuLink capture: " + error.localizedDescription + "\n").utf8))
            exit(EXIT_FAILURE)
        }
    }

    @MainActor
    private static func renderApplicationCover(_ path: String) throws {
        let url = URL(fileURLWithPath: path, isDirectory: true)
        guard path.hasPrefix("/"), url.pathExtension.lowercased() == "app",
            url.resolvingSymlinksInPath().path == path,
            let metadata = Bundle(url: url)?.infoDictionary,
            ["CFBundleIconFile", "CFBundleIconName"].contains(where: {
                (metadata[$0] as? String)?.isEmpty == false
            }) else {
            throw CaptureFailure("Published application does not have a readable bundle icon.")
        }
        let workspace = NSWorkspace.shared
        guard let cover = coverPNG(workspace.icon(forFile: path)),
            cover != coverPNG(workspace.icon(for: .applicationBundle)) else {
            throw CaptureFailure("Published application has no distinct bundle icon.")
        }
        try FileHandle.standardOutput.write(contentsOf: cover)
    }

    @MainActor
    private static func coverPNG(_ image: NSImage) -> Data? {
        let canvas = NSRect(x: 0, y: 0, width: 300, height: 400)
        guard image.isValid,
            let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: 300, pixelsHigh: 400,
                bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
                colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0),
            let graphics = NSGraphicsContext(bitmapImageRep: bitmap) else { return nil }
        NSGraphicsContext.saveGraphicsState()
        defer { NSGraphicsContext.restoreGraphicsState() }
        NSGraphicsContext.current = graphics
        graphics.imageInterpolation = .high
        graphics.cgContext.clear(canvas)
        image.draw(in: NSRect(x: 30, y: 80, width: 240, height: 240), from: .zero,
            operation: .sourceOver, fraction: 1)
        return bitmap.representation(using: .png, properties: [:])
    }

    private struct Display: Encodable {
        let id: CGDirectDisplayID
        let width: Int
        let height: Int
        let main: Bool
        let x: Double
        let y: Double
    }

    private struct DisplayDiagnostics: Encodable {
        let activeDisplays: Int
        let screenCaptureAllowed: Bool
    }

    private static func activeDisplays() throws -> [Display] {
        var count: UInt32 = 0
        guard CGGetActiveDisplayList(0, nil, &count) == .success else {
            throw CaptureFailure("Unable to enumerate active displays.")
        }
        var ids = [CGDirectDisplayID](repeating: 0, count: Int(count))
        guard CGGetActiveDisplayList(count, &ids, &count) == .success else {
            throw CaptureFailure("Unable to read the active display list.")
        }
        let main = CGMainDisplayID()
        return ids.prefix(Int(count)).map { id in
            let origin = CGDisplayBounds(id).origin
            return Display(id: id, width: CGDisplayPixelsWide(id), height: CGDisplayPixelsHigh(id),
                           main: id == main, x: origin.x, y: origin.y)
        }
    }

    private static func writeJson<T: Encodable>(_ result: T) throws {
        try FileHandle.standardOutput.write(contentsOf: JSONEncoder().encode(result))
        try FileHandle.standardOutput.write(contentsOf: Data([10]))
    }

    private static func supportsEncoder(_ codec: Codec) -> Bool {
        var session: VTCompressionSession?
        let status = VTCompressionSessionCreate(
            allocator: nil, width: 1280, height: 720, codecType: codec.type,
            encoderSpecification: codec.encoderSpecification, imageBufferAttributes: codec.imageBufferAttributes,
            compressedDataAllocator: nil,
            outputCallback: nil, refcon: nil, compressionSessionOut: &session
        )
        guard status == noErr, let session else { return false }
        defer { VTCompressionSessionInvalidate(session) }
        do {
            try codec.configureProfile(session)
            guard VTCompressionSessionPrepareToEncodeFrames(session) == noErr else { return false }
            guard codec.fullChroma else { return true }
            return try probeFullChroma(codec, session)
        } catch {
            return false
        }
    }

    private static func probeFullChroma(_ codec: Codec, _ encoder: VTCompressionSession) throws -> Bool {
        var buffer: CVPixelBuffer?
        guard CVPixelBufferCreate(nil, 1280, 720, codec.capturePixelFormat,
                                  [kCVPixelBufferIOSurfacePropertiesKey as String: [:]] as CFDictionary, &buffer) == noErr,
              let buffer else { return false }
        let input = try FullChromaInput(codec, width: 1280, height: 720).convert(buffer)
        let result = ChromaProbeResult()
        let submission = VTCompressionSessionEncodeFrame(
            encoder, imageBuffer: input, presentationTimeStamp: .zero, duration: CMTime(value: 1, timescale: 30),
            frameProperties: nil, infoFlagsOut: nil
        ) { status, _, sample in
            if status == noErr, let sample, let description = CMSampleBufferGetFormatDescription(sample) {
                result.matches = codec.matchesChroma(description)
            }
            result.ready.signal()
        }
        guard submission == noErr,
              VTCompressionSessionCompleteFrames(encoder, untilPresentationTimeStamp: .invalid) == noErr else {
            return false
        }
        return result.ready.wait(timeout: .now() + .milliseconds(500)) == .success && result.matches
    }

    @available(macOS 13.0, *)
    private static func run(_ options: Options) async throws {
        if options.codec.hdr && !Codec.supportsHDRCapture {
            throw CaptureFailure("HDR screen capture requires Apple Silicon and macOS 15 or newer.")
        }
        let allowed = CGPreflightScreenCaptureAccess()
        guard allowed || (options.requestAccess && CGRequestScreenCaptureAccess()) else {
            throw CaptureFailure(
                "Screen Recording permission is required. Enable it in System Settings > Privacy & Security, then restart capture."
            )
        }

        let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
        let displayID = options.displayID ?? CGMainDisplayID()
        guard let display = content.displays.first(where: { $0.displayID == displayID }) else {
            throw CaptureFailure("Display \(displayID) is unavailable for screen capture.")
        }

        let width = options.width ?? (CGDisplayPixelsWide(displayID) & ~1)
        let height = options.height ?? (CGDisplayPixelsHigh(displayID) & ~1)
        try Options.validateSize(width: width, height: height)

        let configuration: SCStreamConfiguration
        if #available(macOS 15.0, *), options.codec.hdr {
            configuration = SCStreamConfiguration(preset: .captureHDRStreamCanonicalDisplay)
            configuration.colorSpaceName = CGColorSpace.itur_2100_PQ
            if !options.codec.fullChroma { configuration.colorMatrix = kCVImageBufferYCbCrMatrix_ITU_R_2020 }
        } else {
            configuration = SCStreamConfiguration()
            if options.codec.fullChroma { configuration.colorSpaceName = CGColorSpace.itur_709 }
        }
        configuration.width = width
        configuration.height = height
        configuration.minimumFrameInterval = CMTime(value: 1, timescale: Int32(options.fps))
        configuration.queueDepth = 3
        configuration.pixelFormat = options.codec.capturePixelFormat
        configuration.showsCursor = options.showsCursor

        let (events, completion) = AsyncStream<Void>.makeStream(bufferingPolicy: .bufferingNewest(1))
        let output = try CaptureOutput(
            width: width, height: height, fps: options.fps,
            bitrate: captureBitrateBps(width: width, height: height, fps: options.fps, kilobits: options.bitrateKbps),
            frameLimit: options.frames, framed: options.framed, codec: options.codec, completion: completion
        )
        let captureQueue = DispatchQueue(label: "org.piulink.macos-capture")
        let stream = SCStream(
            filter: SCContentFilter(display: display, excludingWindows: []),
            configuration: configuration,
            delegate: output
        )
        defer {
            completion.finish()
            // Also invalidate the encoder if stream setup or shutdown throws.
            try? captureQueue.sync { try output.finish() }
        }
        try stream.addStreamOutput(output, type: .screen, sampleHandlerQueue: captureQueue)
        _ = signal(SIGPIPE, SIG_IGN)
        let signals = [SIGTERM, SIGINT].map { signalNumber in
            _ = signal(signalNumber, SIG_IGN)
            let source = DispatchSource.makeSignalSource(signal: signalNumber, queue: .global())
            source.setEventHandler { completion.yield(()) }
            source.resume()
            return source
        }
        _ = signal(SIGUSR1, SIG_IGN)
        let keyframeSignal = DispatchSource.makeSignalSource(signal: SIGUSR1, queue: .global())
        keyframeSignal.setEventHandler { output.requestKeyframe() }
        keyframeSignal.resume()
        defer {
            keyframeSignal.cancel()
            signals.forEach { $0.cancel() }
        }

        try await stream.startCapture()
        captureQueue.sync { output.startIdleRefresh(on: captureQueue) }
        DispatchQueue(label: "org.piulink.macos-capture.stdin").async {
            while let line = readLine(strippingNewline: true) {
                let command = line.trimmingCharacters(in: .whitespacesAndNewlines)
                if command == "cursor 0" {
                    configuration.showsCursor = false
                    stream.updateConfiguration(configuration) { _ in }
                } else if command == "cursor 1" {
                    configuration.showsCursor = true
                    stream.updateConfiguration(configuration) { _ in }
                }
            }
        }
        var iterator = events.makeAsyncIterator()
        _ = await iterator.next()
        do {
            try await stream.stopCapture()
        } catch {
            // If ScreenCaptureKit already stopped, the delegate's error takes precedence.
            try captureQueue.sync { try output.finish() }
            throw error
        }
        try captureQueue.sync { try output.finish() }
    }
}
