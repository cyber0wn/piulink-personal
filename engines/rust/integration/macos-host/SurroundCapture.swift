import AudioToolbox
import CoreAudio
import Darwin
import Foundation

@available(macOS 14.2, *)
enum SurroundCapture {
    private struct Failure: LocalizedError {
        let message: String
        var errorDescription: String? { message }
    }

    private struct Route: Equatable {
        let device: AudioObjectID
        let stream: AudioObjectID
        let uid: String
        let order: [Int]
    }

    static func channelCount() -> Int { route()?.order.count ?? 2 }

    static func run(channels: Int) throws {
        guard (channels == 6 || channels == 8), let route = route(), route.order.count >= channels else {
            throw Failure(message: "The selected system output does not have the requested 48 kHz surround layout.")
        }
        var output = stat()
        let pipeFlags = fcntl(STDOUT_FILENO, F_GETFL)
        guard fstat(STDOUT_FILENO, &output) == 0, (output.st_mode & mode_t(S_IFMT)) == mode_t(S_IFIFO),
              pipeFlags >= 0, fcntl(STDOUT_FILENO, F_SETFL, pipeFlags | O_NONBLOCK) != -1 else {
            throw Failure(message: "Surround PCM requires a Host output pipe.")
        }
        _ = signal(SIGPIPE, SIG_IGN)

        let description = CATapDescription(excludingProcesses: excludedProcesses(), deviceUID: route.uid, stream: 0)
        description.name = "PiuLink Surround Capture"
        description.isPrivate = true
        description.isExclusive = true
        description.isMixdown = false
        description.muteBehavior = .unmuted
        // The SDK for older supported macOS builds has only process IDs.
        if description.responds(to: NSSelectorFromString("setBundleIDs:")) {
            description.setValue([receiverBundleID], forKey: "bundleIDs")
        }
        var tap = kAudioObjectUnknown
        try check(AudioHardwareCreateProcessTap(description, &tap), "Create the system audio tap")
        defer { AudioHardwareDestroyProcessTap(tap) }
        guard let format = property(tap, kAudioTapPropertyFormat, initial: AudioStreamBasicDescription()),
              isFloatPCM(format), format.mChannelsPerFrame == route.order.count, self.route() == route else {
            throw Failure(message: "The selected output or the surround tap format changed.")
        }

        let composition: [String: Any] = [
            kAudioAggregateDeviceNameKey: "PiuLink Surround Capture",
            kAudioAggregateDeviceUIDKey: UUID().uuidString,
            kAudioAggregateDeviceIsPrivateKey: true,
            kAudioAggregateDeviceTapListKey: [[kAudioSubTapUIDKey: description.uuid.uuidString]],
        ]
        var aggregate = kAudioObjectUnknown
        try check(AudioHardwareCreateAggregateDevice(composition as CFDictionary, &aggregate), "Create the private input device")
        defer { AudioHardwareDestroyAggregateDevice(aggregate) }

        let buffer = PCMBuffer(sourceChannels: route.order.count, order: Array(route.order.prefix(channels)))
        let context = Unmanaged.passRetained(buffer)
        defer { context.release() }
        var callback: AudioDeviceIOProcID?
        try check(AudioDeviceCreateIOProcID(aggregate, { _, _, input, _, _, _, context in
            if let context { Unmanaged<PCMBuffer>.fromOpaque(context).takeUnretainedValue().append(input) }
            return noErr
        }, context.toOpaque(), &callback), "Create the surround input callback")
        guard let callback else { throw Failure(message: "Core Audio did not return an input callback.") }
        defer { AudioDeviceDestroyIOProcID(aggregate, callback) }

        let signals = [SIGINT, SIGTERM].map { number in
            _ = signal(number, SIG_IGN)
            let handler = DispatchSource.makeSignalSource(signal: number, queue: .global())
            handler.setEventHandler { buffer.stop() }
            handler.resume()
            return handler
        }
        defer { signals.forEach { $0.cancel() } }
        try check(AudioDeviceStart(aggregate, callback), "Start system audio capture")
        defer { AudioDeviceStop(aggregate, callback) }

        var nextCheck = ProcessInfo.processInfo.systemUptime
        var samples = [Float](repeating: 0, count: channels * 960)
        while !buffer.isStopped {
            let now = ProcessInfo.processInfo.systemUptime
            if now >= nextCheck {
                guard self.route() == route,
                      let format = property(tap, kAudioTapPropertyFormat, initial: AudioStreamBasicDescription()),
                      isFloatPCM(format), format.mChannelsPerFrame == route.order.count else {
                    throw Failure(message: "The surround audio route changed.")
                }
                nextCheck = now + 0.5
            }
            let count = try buffer.take(into: &samples)
            if count == 0 {
                Thread.sleep(forTimeInterval: 0.005)
            } else {
                try samples.withUnsafeBytes {
                    try writePCM(UnsafeRawBufferPointer(start: $0.baseAddress, count: count * MemoryLayout<Float>.size),
                                 buffer: buffer)
                }
            }
        }
    }

    private static func writePCM(_ bytes: UnsafeRawBufferPointer, buffer: PCMBuffer) throws {
        guard let data = bytes.baseAddress else { return }
        var offset = 0
        let deadline = ProcessInfo.processInfo.systemUptime + 0.5
        while offset < bytes.count && !buffer.isStopped {
            let written = write(STDOUT_FILENO, data.advanced(by: offset), bytes.count - offset)
            if written > 0 { offset += written; continue }
            if written < 0 && errno == EINTR { continue }
            guard written < 0 && errno == EAGAIN && ProcessInfo.processInfo.systemUptime < deadline else {
                throw Failure(message: "The Host surround PCM pipe closed or stopped consuming audio.")
            }
            Thread.sleep(forTimeInterval: 0.005)
        }
    }

    private static func check(_ status: OSStatus, _ operation: String) throws {
        guard status == noErr else { throw Failure(message: "\(operation) failed (\(status)).") }
    }

    private static let system = AudioObjectID(kAudioObjectSystemObject)
    private static let receiverBundleID = "labs.atipiu.piulink.mac.stream"
    private static let global = kAudioObjectPropertyScopeGlobal
    private static let output = kAudioObjectPropertyScopeOutput

    private static func address(_ selector: AudioObjectPropertySelector, scope: AudioObjectPropertyScope) -> AudioObjectPropertyAddress {
        AudioObjectPropertyAddress(mSelector: selector, mScope: scope, mElement: kAudioObjectPropertyElementMain)
    }

    private static func property<T>(_ object: AudioObjectID, _ selector: AudioObjectPropertySelector,
                                    scope: AudioObjectPropertyScope = global, initial: T) -> T? {
        var key = address(selector, scope: scope)
        var value = initial
        var size = UInt32(MemoryLayout<T>.size)
        let status = withUnsafeMutableBytes(of: &value) {
            AudioObjectGetPropertyData(object, &key, 0, nil, &size, $0.baseAddress!)
        }
        return status == noErr && size == MemoryLayout<T>.size ? value : nil
    }

    private static func objects(_ object: AudioObjectID, _ selector: AudioObjectPropertySelector,
                                scope: AudioObjectPropertyScope = global) -> [AudioObjectID]? {
        var key = address(selector, scope: scope)
        var size: UInt32 = 0
        let stride = MemoryLayout<AudioObjectID>.stride
        guard AudioObjectGetPropertyDataSize(object, &key, 0, nil, &size) == noErr,
              size <= 16_384, size.isMultiple(of: UInt32(stride)) else { return nil }
        if size == 0 { return [] }
        var result = [AudioObjectID](repeating: 0, count: Int(size) / stride)
        let status = result.withUnsafeMutableBytes {
            AudioObjectGetPropertyData(object, &key, 0, nil, &size, $0.baseAddress!)
        }
        return status == noErr && Int(size) == result.count * stride ? result : nil
    }

    private static func string(_ object: AudioObjectID, _ selector: AudioObjectPropertySelector) -> String? {
        property(object, selector, initial: nil as Unmanaged<CFString>?)?.map { $0.takeRetainedValue() as String }
    }

    private static func excludedProcesses() -> [AudioObjectID] {
        var processID = getpid()
        var key = address(kAudioHardwarePropertyTranslatePIDToProcessObject, scope: global)
        var own = kAudioObjectUnknown
        var size = UInt32(MemoryLayout<AudioObjectID>.size)
        let status = AudioObjectGetPropertyData(system, &key, UInt32(MemoryLayout<pid_t>.size), &processID, &size, &own)
        var excluded = status == noErr && own != kAudioObjectUnknown ? [own] : []
        for process in objects(system, kAudioHardwarePropertyProcessObjectList) ?? [] where process != own {
            if string(process, kAudioProcessPropertyBundleID) == receiverBundleID {
                excluded.append(process)
            }
        }
        return excluded
    }

    private static func route() -> Route? {
        guard let device = property(system, kAudioHardwarePropertyDefaultOutputDevice, initial: kAudioObjectUnknown),
              device != kAudioObjectUnknown,
              let uid = string(device, kAudioDevicePropertyDeviceUID), !uid.isEmpty,
              let streams = objects(device, kAudioDevicePropertyStreams, scope: output), streams.count == 1,
              let stream = streams.first,
              let format = property(stream, kAudioStreamPropertyVirtualFormat, initial: AudioStreamBasicDescription()),
              isFloatPCM(format), let labels = channelLabels(device), let order = gameStreamOrder(labels),
              format.mChannelsPerFrame == labels.count else { return nil }
        return Route(device: device, stream: stream, uid: uid, order: order)
    }

    private static func isFloatPCM(_ format: AudioStreamBasicDescription) -> Bool {
        let flags = format.mFormatFlags
        let planar = flags & kAudioFormatFlagIsNonInterleaved != 0
        return format.mFormatID == kAudioFormatLinearPCM && format.mSampleRate == 48_000 &&
            (format.mChannelsPerFrame == 6 || format.mChannelsPerFrame == 8) &&
            format.mBitsPerChannel == 32 && format.mFramesPerPacket == 1 &&
            format.mBytesPerFrame == (planar ? 4 : 4 * format.mChannelsPerFrame) &&
            flags & kAudioFormatFlagIsFloat != 0 && flags & kAudioFormatFlagIsPacked != 0 &&
            flags & kAudioFormatFlagIsBigEndian == 0
    }

    private static func channelLabels(_ device: AudioObjectID) -> [AudioChannelLabel]? {
        var key = address(kAudioDevicePropertyPreferredChannelLayout, scope: output)
        var size: UInt32 = 0
        guard AudioObjectGetPropertyDataSize(device, &key, 0, nil, &size) == noErr else { return nil }
        return layout(size: &size) {
            AudioObjectGetPropertyData(device, &key, 0, nil, &$0, $1)
        }
    }

    static func layout(size: inout UInt32, get: (inout UInt32, UnsafeMutableRawPointer) -> OSStatus,
                       expand: Bool = true) -> [AudioChannelLabel]? {
        let offset = MemoryLayout<AudioChannelLayout>.offset(of: \.mChannelDescriptions)!
        guard Int(size) >= offset, size <= 4096 else { return nil }
        let capacity = Int(size)
        let storage = UnsafeMutableRawPointer.allocate(byteCount: capacity, alignment: MemoryLayout<AudioChannelLayout>.alignment)
        defer { storage.deallocate() }
        guard get(&size, storage) == noErr, (offset...capacity).contains(Int(size)) else { return nil }
        // The variable-length layout may have only the header and no channel descriptions.
        var tag = storage.load(as: AudioChannelLayoutTag.self)
        // AudioFormatGetProperty expands the descriptions but can preserve the original layout tag.
        if !expand || tag == kAudioChannelLayoutTag_UseChannelDescriptions {
            let count = Int(storage.load(fromByteOffset: 8, as: UInt32.self))
            let stride = MemoryLayout<AudioChannelDescription>.stride
            guard (count == 6 || count == 8), offset + count * stride <= Int(size) else { return nil }
            let first = storage.advanced(by: offset).assumingMemoryBound(to: AudioChannelDescription.self)
            return (0..<count).map { first[$0].mChannelLabel }
        }
        let useBitmap = tag == kAudioChannelLayoutTag_UseChannelBitmap
        if useBitmap { tag = storage.load(fromByteOffset: 4, as: UInt32.self) }
        let selector = useBitmap ? kAudioFormatProperty_ChannelLayoutForBitmap : kAudioFormatProperty_ChannelLayoutForTag
        var expanded: UInt32 = 0
        guard AudioFormatGetPropertyInfo(selector, 4, &tag, &expanded) == noErr else { return nil }
        return layout(size: &expanded, get: { AudioFormatGetProperty(selector, 4, &tag, &$0, $1) }, expand: false)
    }

    static func gameStreamOrder(_ labels: [AudioChannelLabel]) -> [Int]? {
        let front = [kAudioChannelLabel_Left, kAudioChannelLabel_Right, kAudioChannelLabel_Center, kAudioChannelLabel_LFEScreen]
        let surround = [kAudioChannelLabel_LeftSurround, kAudioChannelLabel_RightSurround]
        let back = [kAudioChannelLabel_RearSurroundLeft, kAudioChannelLabel_RearSurroundRight]
        let direct = [kAudioChannelLabel_LeftSurroundDirect, kAudioChannelLabel_RightSurroundDirect]
        let orders: [[AudioChannelLabel]]
        switch labels.count {
        case 6: orders = [front + surround, front + back, front + direct]
        case 8: orders = [front + back + surround, front + back + direct, front + surround + direct]
        default: return nil
        }
        let present = Set(labels)
        guard present.count == labels.count, let speakers = orders.first(where: { Set($0) == present }) else { return nil }
        return speakers.compactMap { labels.firstIndex(of: $0) }
    }

    private final class PCMBuffer: @unchecked Sendable {
        private let lock = NSLock()
        private let sourceChannels: Int
        private let order: [Int]
        private var samples: [Float]
        private var start = 0
        private var count = 0
        private var failure: Failure?
        private var stopped = false

        init(sourceChannels: Int, order: [Int]) {
            self.sourceChannels = sourceChannels
            self.order = order
            samples = [Float](repeating: 0, count: order.count * 8192)
        }

        func stop() { lock.withLock { stopped = true } }
        var isStopped: Bool { lock.withLock { stopped } }

        func append(_ input: UnsafePointer<AudioBufferList>) {
            // The hardware callback may never wait for a slow stdout reader.
            guard lock.try() else { return }
            defer { lock.unlock() }
            guard !stopped, failure == nil else { return }
            let buffers = UnsafeMutableAudioBufferListPointer(UnsafeMutablePointer(mutating: input))
            let interleaved = buffers.count == 1 && buffers[0].mNumberChannels == sourceChannels
            let planar = buffers.count == sourceChannels && buffers.allSatisfy { $0.mNumberChannels == 1 }
            guard interleaved || planar, let first = buffers.first else {
                failure = Failure(message: "The surround tap changed its audio buffer layout.")
                return
            }
            let sourceStride = interleaved ? sourceChannels : 1
            let bytesPerFrame = MemoryLayout<Float>.stride * sourceStride
            let bytes = Int(first.mDataByteSize)
            guard bytes > 0 else { return }
            guard bytes % bytesPerFrame == 0,
                  buffers.allSatisfy({ $0.mData != nil && $0.mDataByteSize == first.mDataByteSize }) else {
                failure = Failure(message: "The surround tap returned incomplete audio buffers.")
                return
            }
            let frames = bytes / bytesPerFrame
            guard frames <= (samples.count - count) / order.count else {
                failure = Failure(message: "The Host could not keep up with the surround tap.")
                return
            }
            var end = (start + count) % samples.count
            withUnsafeTemporaryAllocation(of: UnsafePointer<Float>?.self, capacity: order.count) { channels in
                for position in order.indices {
                    let channel = order[position]
                    let sound = buffers[interleaved ? 0 : channel].mData!.assumingMemoryBound(to: Float.self)
                    channels[position] = UnsafePointer(sound.advanced(by: interleaved ? channel : 0))
                }
                for frame in 0..<frames {
                    let source = frame * sourceStride
                    for position in order.indices {
                        samples[end] = channels[position]![source]
                        end += 1
                        if end == samples.count { end = 0 }
                    }
                }
            }
            count += frames * order.count
        }

        func take(into output: inout [Float]) throws -> Int {
            try lock.withLock {
                if let failure { throw failure }
                let size = min(count, output.count)
                for index in 0..<size {
                    output[index] = samples[start]
                    start += 1
                    if start == samples.count { start = 0 }
                }
                count -= size
                return size
            }
        }
    }
}
