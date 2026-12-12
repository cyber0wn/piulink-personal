import CoreAudio
import Darwin
import Foundation

private let loopbackUID = "BlackHole2ch_UID"
private let sourceRate = 16_000.0
private let samplesPerFrame = 320
private let frameBytes = samplesPerFrame * 2

private func property<Value>(_ object: AudioObjectID, _ selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope = kAudioObjectPropertyScopeGlobal, initial: Value) -> Value? {
    var address = AudioObjectPropertyAddress(mSelector: selector, mScope: scope, mElement: kAudioObjectPropertyElementMain)
    var value = initial
    var size = UInt32(MemoryLayout<Value>.size)
    let status = withUnsafeMutableBytes(of: &value) { bytes in
        AudioObjectGetPropertyData(object, &address, 0, nil, &size, bytes.baseAddress!)
    }
    return status == noErr && size == MemoryLayout<Value>.size ? value : nil
}

private func audioIDs(_ object: AudioObjectID, _ selector: AudioObjectPropertySelector,
    scope: AudioObjectPropertyScope = kAudioObjectPropertyScopeGlobal) -> [AudioObjectID] {
    var address = AudioObjectPropertyAddress(mSelector: selector, mScope: scope, mElement: kAudioObjectPropertyElementMain)
    var size: UInt32 = 0
    guard AudioObjectGetPropertyDataSize(object, &address, 0, nil, &size) == noErr,
          size > 0, size <= 16_384, size % 4 == 0 else { return [] }
    var ids = [AudioObjectID](repeating: 0, count: Int(size / 4))
    let status = ids.withUnsafeMutableBytes { bytes in
        AudioObjectGetPropertyData(object, &address, 0, nil, &size, bytes.baseAddress!)
    }
    return status == noErr ? Array(ids.prefix(Int(size / 4))) : []
}

private struct Loopback {
    let device: AudioDeviceID
    let sampleRate: Double

    static func find(_ uid: String) -> Loopback? {
        guard uid == loopbackUID else { return nil }
        for device in audioIDs(AudioObjectID(kAudioObjectSystemObject), kAudioHardwarePropertyDevices) {
            let rawUID = property(device, kAudioDevicePropertyDeviceUID, initial: nil as Unmanaged<CFString>?)
            guard let name = rawUID?.map({ $0.takeRetainedValue() as String }), name == uid,
                  property(device, kAudioDevicePropertyTransportType, initial: UInt32(0)) == kAudioDeviceTransportTypeVirtual,
                  property(device, kAudioDevicePropertyDeviceIsAlive, initial: UInt32(0)) == 1 else { continue }
            let inputs = audioIDs(device, kAudioDevicePropertyStreams, scope: kAudioObjectPropertyScopeInput)
            let outputs = audioIDs(device, kAudioDevicePropertyStreams, scope: kAudioObjectPropertyScopeOutput)
            guard inputs.count == 1, outputs.count == 1,
                  let format = property(outputs[0], kAudioStreamPropertyVirtualFormat, initial: AudioStreamBasicDescription()),
                  format.mFormatID == kAudioFormatLinearPCM,
                  format.mFormatFlags == kAudioFormatFlagIsFloat | kAudioFormatFlagsNativeEndian | kAudioFormatFlagIsPacked,
                  format.mChannelsPerFrame == 2, format.mBitsPerChannel == 32, format.mBytesPerFrame == 8,
                  (16_000...768_000).contains(format.mSampleRate) else { continue }
            return Loopback(device: device, sampleRate: format.mSampleRate)
        }
        return nil
    }

    func inputIsInUse() -> Bool {
        guard #available(macOS 14.2, *) else { return false }
        return audioIDs(AudioObjectID(kAudioObjectSystemObject), kAudioHardwarePropertyProcessObjectList).contains { process in
            property(process, kAudioProcessPropertyIsRunningInput, initial: UInt32(0)) == 1 &&
                audioIDs(process, kAudioProcessPropertyDevices, scope: kAudioObjectPropertyScopeInput).contains(device)
        }
    }
}

private final class VoiceBuffer {
    private let lock = NSLock()
    private var storage = [Float](repeating: 0, count: 6 * samplesPerFrame)
    private var start = 0
    private var count = 0
    private var position = 0.0
    private var lastFrame: UInt64 = 0
    private let step: Double

    init(rate: Double) {
        step = sourceRate / rate
    }

    func push(_ frame: Data, now: UInt64) {
        guard frame.count == frameBytes else { return }
        lock.lock()
        defer { lock.unlock() }
        if now &- lastFrame > 250_000_000 {
            count = 0
            position = 0
        }
        let excess = max(0, count + samplesPerFrame - storage.count)
        if excess > 0 {
            start = (start + excess) % storage.count
            count -= excess
            position = 0
        }
        frame.withUnsafeBytes { bytes in
            for index in 0..<samplesPerFrame {
                let sample = UInt16(bytes[index * 2]) | UInt16(bytes[index * 2 + 1]) << 8
                storage[(start + count + index) % storage.count] = Float(Int16(bitPattern: sample)) / 32768
            }
        }
        count += samplesPerFrame
        lastFrame = now
    }

    func render(_ result: UnsafeMutableBufferPointer<Float>, now: UInt64) {
        // Core Audio preclears the output buffer. A held producer lock or stale
        // input therefore yields silence instead of blocking the I/O thread.
        guard lock.try() else { return }
        defer { lock.unlock() }
        if now &- lastFrame > 250_000_000 {
            count = 0
            position = 0
        }
        for index in stride(from: 0, to: result.count, by: 2) {
            guard count > 1 else { break }
            let following = storage[(start + 1) % storage.count]
            let sample = storage[start] + (following - storage[start]) * Float(position)
            result[index] = sample
            result[index + 1] = sample
            position += step
            if position >= 1 {
                start = (start + 1) % storage.count
                count -= 1
                position -= 1
            }
        }
    }
}

private let renderCallback: AudioDeviceIOProc = { _, _, _, _, output, _, context in
    guard let context, output.pointee.mNumberBuffers == 1 else { return noErr }
    let buffer = output.pointee.mBuffers
    guard let bytes = buffer.mData, buffer.mNumberChannels == 2, buffer.mDataByteSize % 8 == 0 else { return noErr }
    let floats = UnsafeMutableBufferPointer(start: bytes.assumingMemoryBound(to: Float.self),
        count: Int(buffer.mDataByteSize / 4))
    Unmanaged<VoiceBuffer>.fromOpaque(context).takeUnretainedValue()
        .render(floats, now: DispatchTime.now().uptimeNanoseconds)
    return noErr
}

private enum HelperError: Error { case unavailable, badArguments }

// A journal exists only for a change that this invocation was prepared to make.
// The renderer and any recovery process serialize across the same profile lock.
struct DefaultInputRoute {
    let journal: URL
    let current: () -> String?
    let canSelect: (String) -> Bool
    let select: (String, String) -> Bool
    var now: () -> Date = { Date() }

    private struct Snapshot: Codable {
        let previous: String
        let target: String
        let created: Date
    }

    func recover() throws -> Bool {
        guard FileManager.default.fileExists(atPath: journal.path) else { return true }
        let contents = try Data(contentsOf: journal)
        guard contents.count <= 8192 else { throw HelperError.unavailable }
        let state = try JSONDecoder().decode(Snapshot.self, from: contents)
        guard state.target == loopbackUID, !state.previous.isEmpty, state.previous != state.target else {
            throw HelperError.unavailable
        }
        guard let observed = current() else { return false }
        if observed == state.target {
            guard canSelect(state.previous), select(state.previous, state.target) else { return false }
        } else if observed == state.previous, now().timeIntervalSince(state.created) < 2 {
            // A process can die while the asynchronous change is still pending.
            return false
        }
        try FileManager.default.removeItem(at: journal)
        return true
    }

    func acquire() throws -> Bool {
        guard try recover(), let previous = current(), previous != loopbackUID,
              canSelect(previous), canSelect(loopbackUID) else { return false }
        // A helper killed after the HAL call can be recovered by another process.
        let state = Snapshot(previous: previous, target: loopbackUID, created: now())
        try JSONEncoder().encode(state).write(to: journal, options: .atomic)
        if select(loopbackUID, previous) { return true }
        // An asynchronous write that missed verification may still complete.
        // Leave the durable record for route teardown or the next launch.
        return false
    }
}

private func deviceUID(_ device: AudioDeviceID) -> String? {
    property(device, kAudioDevicePropertyDeviceUID, initial: nil as Unmanaged<CFString>?)?
        .map { $0.takeRetainedValue() as String }
}

private let systemAudioObject = AudioObjectID(kAudioObjectSystemObject)

private func currentInputUID() -> String? {
    guard let device = property(systemAudioObject, kAudioHardwarePropertyDefaultInputDevice, initial: AudioDeviceID(0)),
          device != 0 else { return nil }
    return deviceUID(device)
}

private func selectableInput(_ uid: String) -> AudioDeviceID? {
    if uid == loopbackUID, Loopback.find(uid) == nil { return nil }
    let matches = audioIDs(systemAudioObject, kAudioHardwarePropertyDevices).filter { device in
        deviceUID(device) == uid && property(device, kAudioDevicePropertyDeviceIsAlive, initial: UInt32(0)) == 1 &&
            property(device, kAudioDevicePropertyDeviceCanBeDefaultDevice,
                scope: kAudioObjectPropertyScopeInput, initial: UInt32(0)) == 1
    }
    return matches.count == 1 ? matches[0] : nil
}

private func selectInput(_ uid: String, replacing expected: String) -> Bool {
    guard let device = selectableInput(uid), currentInputUID() == expected else { return false }
    var address = AudioObjectPropertyAddress(mSelector: kAudioHardwarePropertyDefaultInputDevice,
        mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
    var target = device
    guard AudioObjectSetPropertyData(systemAudioObject, &address, 0, nil,
        UInt32(MemoryLayout<AudioDeviceID>.size), &target) == noErr else { return false }
    // The HAL may accept a deferred property write. Read it back with a bounded wait.
    for _ in 0..<40 {
        if let observed = currentInputUID(), observed != expected { return observed == uid }
        usleep(10_000)
    }
    return currentInputUID() == uid
}

private struct InputRouteLock {
    let fd: Int32
    let policy: DefaultInputRoute

    init(_ path: String) throws {
        guard path.hasPrefix("/"), URL(fileURLWithPath: path).lastPathComponent == "microphone-route.json" else {
            throw HelperError.badArguments
        }
        fd = open(path + ".lock", O_RDWR | O_CREAT | O_CLOEXEC | O_NOFOLLOW, S_IRUSR | S_IWUSR)
        guard fd >= 0 else { throw HelperError.unavailable }
        guard flock(fd, LOCK_EX | LOCK_NB) == 0 else { close(fd); throw HelperError.unavailable }
        policy = DefaultInputRoute(journal: URL(fileURLWithPath: path), current: currentInputUID,
            canSelect: { selectableInput($0) != nil }, select: selectInput)
    }
}

private func sendToLoopback(_ uid: String, routePath: String? = nil) throws {
    guard let loopback = Loopback.find(uid) else { throw HelperError.unavailable }
    let voice = VoiceBuffer(rate: loopback.sampleRate)
    let context = Unmanaged.passRetained(voice)
    defer { context.release() }
    var callback: AudioDeviceIOProcID?
    guard AudioDeviceCreateIOProcID(loopback.device, renderCallback, context.toOpaque(), &callback) == noErr,
          let callback else { throw HelperError.unavailable }
    defer { AudioDeviceDestroyIOProcID(loopback.device, callback) }
    var input = AudioObjectPropertyAddress(mSelector: kAudioDevicePropertyIOProcStreamUsage,
        mScope: kAudioObjectPropertyScopeInput, mElement: kAudioObjectPropertyElementMain)
    var usage = AudioHardwareIOProcStreamUsage(mIOProc: unsafeBitCast(callback, to: UnsafeMutableRawPointer.self),
        mNumberStreams: 1, mStreamIsOn: 0)
    guard AudioObjectSetPropertyData(loopback.device, &input, 0, nil,
        UInt32(MemoryLayout<AudioHardwareIOProcStreamUsage>.size), &usage) == noErr,
        AudioDeviceStart(loopback.device, callback) == noErr else { throw HelperError.unavailable }
    defer { AudioDeviceStop(loopback.device, callback) }
    try FileHandle.standardOutput.write(contentsOf: Data("READY\n".utf8))
    var frame = Data()
    var route: InputRouteLock?
    var routeAttempted = false
    defer {
        if let route {
            _ = try? route.policy.recover()
            close(route.fd)
        }
    }
    var nextCheck = DispatchTime.now().uptimeNanoseconds + 1_000_000_000
    while let bytes = try FileHandle.standardInput.read(upToCount: frameBytes - frame.count), !bytes.isEmpty {
        frame.append(bytes)
        guard frame.count == frameBytes else { continue }
        // READY reports the renderer only. Rust relays a complete frame after
        // its authenticated upgrade and rechecks that session before each write.
        if !routeAttempted, let routePath {
            routeAttempted = true
            route = try? InputRouteLock(routePath)
            _ = try? route?.policy.acquire()
        }
        let now = DispatchTime.now().uptimeNanoseconds
        if now >= nextCheck {
            guard let current = Loopback.find(uid), current.device == loopback.device,
                  current.sampleRate == loopback.sampleRate else { throw HelperError.unavailable }
            nextCheck = now + 1_000_000_000
        }
        voice.push(frame, now: now)
        frame.removeAll(keepingCapacity: true)
    }
}

@main
private struct MicrophoneHelper {
    static func main() {
        let arguments = Array(CommandLine.arguments.dropFirst())
        do {
#if PIULINK_MICROPHONE_ROUTE_TESTS
            if arguments == ["--test-default-input-route"] {
                try testDefaultInputRoute()
                return
            }
#endif
            if arguments == ["--list"] {
                let devices = Loopback.find(loopbackUID).map { _ in [["id": loopbackUID, "name": "BlackHole 2ch"]] } ?? []
                try FileHandle.standardOutput.write(contentsOf: JSONEncoder().encode(devices))
            } else if arguments.count == 2, arguments[0] == "--in-use" {
                guard let device = Loopback.find(arguments[1]) else { throw HelperError.unavailable }
                print(device.inputIsInUse())
            } else if arguments.count == 2, arguments[0] == "--device" {
                try sendToLoopback(arguments[1])
            } else if arguments.count == 4, arguments[0] == "--device", arguments[2] == "--default-input-route" {
                try sendToLoopback(arguments[1], routePath: arguments[3])
            } else if arguments.count == 2, arguments[0] == "--recover-default-input" {
                let route = try InputRouteLock(arguments[1])
                defer { close(route.fd) }
                guard try route.policy.recover() else { throw HelperError.unavailable }
            } else if arguments == ["--help"] {
                print("Usage: PiuLinkMicrophone --list | --in-use UID | --device UID [--default-input-route JOURNAL] | --recover-default-input JOURNAL")
            } else {
                throw HelperError.badArguments
            }
        } catch {
            FileHandle.standardError.write(Data("PiuLink microphone loopback unavailable.\n".utf8))
            exit(1)
        }
    }
}
