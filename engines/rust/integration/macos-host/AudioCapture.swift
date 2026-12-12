import AudioToolbox
import CoreGraphics
import CoreMedia
import Darwin
import Foundation
import ScreenCaptureKit

private struct AudioFailure: LocalizedError {
    let message: String
    var errorDescription: String? { message }

    init(_ message: String) { self.message = message }
}

private final class OpusEncoder {
    private struct Input {
        var pointer: UnsafeMutablePointer<Float>
        var frames: UInt32
    }

    let frames: Int
    private let encoder: AudioConverterRef
    private let packetBytes: Int

    init(milliseconds: Int) throws {
        frames = milliseconds * 48
        // 128 kb/s constant rate gives a fixed packet size for GameStream FEC.
        packetBytes = milliseconds * 16
        var source = AudioStreamBasicDescription(
            mSampleRate: 48_000, mFormatID: kAudioFormatLinearPCM,
            mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked,
            mBytesPerPacket: 8, mFramesPerPacket: 1, mBytesPerFrame: 8,
            mChannelsPerFrame: 2, mBitsPerChannel: 32, mReserved: 0
        )
        var target = AudioStreamBasicDescription(
            mSampleRate: 48_000, mFormatID: kAudioFormatOpus, mFormatFlags: 0,
            mBytesPerPacket: 0, mFramesPerPacket: UInt32(frames), mBytesPerFrame: 0,
            mChannelsPerFrame: 2, mBitsPerChannel: 0, mReserved: 0
        )
        var converter: AudioConverterRef?
        let creation = AudioConverterNew(&source, &target, &converter)
        guard creation == noErr, let converter else {
            throw AudioFailure("Unable to create the AudioToolbox Opus encoder (\(creation)).")
        }
        var mode = UInt32(kAudioCodecBitRateControlMode_Constant)
        var bitrate: UInt32 = 128_000
        var targetSize = UInt32(MemoryLayout<AudioStreamBasicDescription>.size)
        let modeStatus = AudioConverterSetProperty(
            converter, kAudioCodecPropertyBitRateControlMode, 4, &mode
        )
        let rateStatus = AudioConverterSetProperty(converter, kAudioConverterEncodeBitRate, 4, &bitrate)
        let formatStatus = AudioConverterGetProperty(
            converter, kAudioConverterCurrentOutputStreamDescription, &targetSize, &target
        )
        guard modeStatus == noErr, rateStatus == noErr, formatStatus == noErr,
            target.mFramesPerPacket == UInt32(frames) else {
            AudioConverterDispose(converter)
            throw AudioFailure("Unable to configure fixed-rate stereo Opus (\(modeStatus), \(rateStatus), \(formatStatus)).")
        }
        encoder = converter
    }

    deinit { AudioConverterDispose(encoder) }

    func encode(_ pcm: UnsafeMutableBufferPointer<Float>) throws -> Data {
        guard pcm.count >= frames * 2, let first = pcm.baseAddress else {
            throw AudioFailure("The Opus frame has too little PCM data.")
        }
        var source = Input(pointer: first, frames: UInt32(frames))
        var result = Data(count: packetBytes)
        var packets: UInt32 = 1
        var description = AudioStreamPacketDescription()
        let status: OSStatus = result.withUnsafeMutableBytes { destination in
            var output = AudioBufferList(
                mNumberBuffers: 1,
                mBuffers: AudioBuffer(
                    mNumberChannels: 2, mDataByteSize: UInt32(destination.count), mData: destination.baseAddress
                )
            )
            return AudioConverterFillComplexBuffer(
                encoder, { _, requested, available, _, context in
                    guard let context else { return -50 }
                    let input = context.assumingMemoryBound(to: Input.self)
                    let count = min(requested.pointee, input.pointee.frames)
                    requested.pointee = count
                    available.pointee = AudioBufferList(
                        mNumberBuffers: 1,
                        mBuffers: AudioBuffer(
                            mNumberChannels: 2, mDataByteSize: count * 8, mData: input.pointee.pointer
                        )
                    )
                    input.pointee.pointer += Int(count) * 2
                    input.pointee.frames -= count
                    return noErr
                }, &source, &packets, &output, &description
            )
        }
        guard status == noErr, packets == 1, description.mStartOffset == 0,
            Int(description.mDataByteSize) == packetBytes, source.frames == 0 else {
            throw AudioFailure("Unable to produce one fixed-length Opus packet (\(status)).")
        }
        return result
    }
}

@available(macOS 13.0, *)
private final class AudioOutput: NSObject, SCStreamOutput, SCStreamDelegate {
    private let encoder: OpusEncoder
    private let events: AsyncStream<AudioFailure?>.Continuation
    private var pcm = [Float]()

    init(milliseconds: Int, events: AsyncStream<AudioFailure?>.Continuation) throws {
        encoder = try OpusEncoder(milliseconds: milliseconds)
        self.events = events
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        events.yield(AudioFailure("ScreenCaptureKit audio stopped: \(error.localizedDescription)"))
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer sample: CMSampleBuffer, of type: SCStreamOutputType) {
        guard type == .audio, CMSampleBufferDataIsReady(sample) else { return }
        do {
            try appendAudio(sample)
            let frameLength = encoder.frames * 2
            var consumed = 0
            while pcm.count - consumed >= frameLength {
                let encoded = try pcm.withUnsafeMutableBufferPointer { buffer in
                    try encoder.encode(UnsafeMutableBufferPointer(rebasing: buffer[consumed...]))
                }
                var size = UInt32(encoded.count).bigEndian
                var record = Data(bytes: &size, count: 4)
                record.append(encoded)
                try FileHandle.standardOutput.write(contentsOf: record)
                consumed += frameLength
            }
            pcm.removeFirst(consumed)
        } catch {
            events.yield(AudioFailure("Unable to transmit system audio: \(error.localizedDescription)"))
        }
    }

    private func appendAudio(_ sample: CMSampleBuffer) throws {
        guard let format = CMSampleBufferGetFormatDescription(sample),
            let asbd = CMAudioFormatDescriptionGetStreamBasicDescription(format)?.pointee,
            asbd.mFormatID == kAudioFormatLinearPCM, asbd.mSampleRate == 48_000,
            asbd.mChannelsPerFrame == 2, asbd.mBitsPerChannel == 32,
            asbd.mFormatFlags & kAudioFormatFlagIsFloat != 0 else {
            throw AudioFailure("ScreenCaptureKit did not return 48 kHz stereo floating-point PCM.")
        }
        let frames = CMSampleBufferGetNumSamples(sample)
        guard frames > 0 else { return }
        let bytes = MemoryLayout<AudioBufferList>.size + MemoryLayout<AudioBuffer>.stride
        let raw = UnsafeMutableRawPointer.allocate(byteCount: bytes, alignment: MemoryLayout<AudioBufferList>.alignment)
        defer { raw.deallocate() }
        let list = raw.bindMemory(to: AudioBufferList.self, capacity: 1)
        var block: CMBlockBuffer?
        let status = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sample, bufferListSizeNeededOut: nil, bufferListOut: list, bufferListSize: bytes,
            blockBufferAllocator: nil, blockBufferMemoryAllocator: nil, flags: 0, blockBufferOut: &block
        )
        guard status == noErr else { throw AudioFailure("Unable to read PCM audio buffers (\(status)).") }

        try withExtendedLifetime(block) {
            let buffers = UnsafeMutableAudioBufferListPointer(list)
            func floats(_ buffer: AudioBuffer, count: Int) throws -> UnsafeBufferPointer<Float> {
                guard let data = buffer.mData, Int(buffer.mDataByteSize) >= count * MemoryLayout<Float>.size else {
                    throw AudioFailure("ScreenCaptureKit returned an incomplete PCM buffer.")
                }
                return UnsafeBufferPointer(start: data.assumingMemoryBound(to: Float.self), count: count)
            }
            if buffers.count == 1 && buffers[0].mNumberChannels == 2 {
                pcm.append(contentsOf: try floats(buffers[0], count: frames * 2))
            } else if buffers.count == 2 && buffers.allSatisfy({ $0.mNumberChannels == 1 }) {
                let left = try floats(buffers[0], count: frames)
                let right = try floats(buffers[1], count: frames)
                for frame in 0..<frames {
                    pcm.append(left[frame])
                    pcm.append(right[frame])
                }
            } else {
                throw AudioFailure("ScreenCaptureKit returned an unsupported PCM layout.")
            }
        }
    }
}

@main
private struct AudioCapture {
    static func main() async {
        do {
            guard #available(macOS 13.0, *) else {
                throw AudioFailure("System audio capture requires macOS 13 or newer.")
            }
            let arguments = CommandLine.arguments
            if Array(arguments.dropFirst()) == ["--surround-capabilities"] {
                if #available(macOS 14.2, *) {
                    print(SurroundCapture.channelCount())
                } else {
                    print(2)
                }
                return
            }
            if arguments.count == 3, arguments[1] == "--surround-pcm" {
                guard #available(macOS 14.2, *), let channels = Int(arguments[2]), channels == 6 || channels == 8 else {
                    throw AudioFailure("Surround capture requires macOS 14.2 or newer and 6 or 8 channels.")
                }
                try SurroundCapture.run(channels: channels)
                return
            }
            guard arguments.count == 3, arguments[1] == "--packet-ms",
                let duration = Int(arguments[2]), [5, 10, 20, 40, 60].contains(duration) else {
                throw AudioFailure("Usage: PiuLinkAudioCapture --packet-ms 5|10|20|40|60 | --surround-capabilities | --surround-pcm 6|8")
            }
            try await run(milliseconds: duration)
        } catch {
            FileHandle.standardError.write(Data(("PiuLink audio: " + error.localizedDescription + "\n").utf8))
            exit(EXIT_FAILURE)
        }
    }

    @available(macOS 13.0, *)
    private static func run(milliseconds: Int) async throws {
        guard CGPreflightScreenCaptureAccess() else {
            throw AudioFailure("Screen and System Audio Recording permission is required for audio capture.")
        }
        let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
        guard let display = content.displays.first(where: { $0.displayID == CGMainDisplayID() }) else {
            throw AudioFailure("The main display is unavailable for system audio capture.")
        }
        // Avoid feeding the integrated receiver's playback back into a
        // same-Mac session. External receivers should be muted for loopback.
        let ignoredApps = content.applications.filter { $0.bundleIdentifier == "labs.atipiu.piulink.mac.stream" }
        let filter = SCContentFilter(display: display, excludingApplications: ignoredApps, exceptingWindows: [])
        let configuration = SCStreamConfiguration()
        configuration.width = 2
        configuration.height = 2
        configuration.minimumFrameInterval = CMTime(value: 1, timescale: 1)
        configuration.capturesAudio = true
        configuration.sampleRate = 48_000
        configuration.channelCount = 2
        configuration.excludesCurrentProcessAudio = true

        let (events, notify) = AsyncStream<AudioFailure?>.makeStream(bufferingPolicy: .bufferingOldest(1))
        let output = try AudioOutput(milliseconds: milliseconds, events: notify)
        let stream = SCStream(filter: filter, configuration: configuration, delegate: output)
        let queue = DispatchQueue(label: "labs.atipiu.piulink.audio")
        try stream.addStreamOutput(output, type: .audio, sampleHandlerQueue: queue)
        _ = signal(SIGPIPE, SIG_IGN)
        let handlers = [SIGINT, SIGTERM].map { number in
            _ = signal(number, SIG_IGN)
            let handler = DispatchSource.makeSignalSource(signal: number, queue: .global())
            handler.setEventHandler { notify.yield(nil) }
            handler.resume()
            return handler
        }
        defer {
            notify.finish()
            handlers.forEach { $0.cancel() }
        }

        try await stream.startCapture()
        var iterator = events.makeAsyncIterator()
        let failure = await iterator.next() ?? nil
        if let failure {
            try? await stream.stopCapture()
            throw failure
        }
        try await stream.stopCapture()
    }
}
