import AVFoundation
import CoreMedia
import Darwin
import Foundation

// The authenticated stream remains in the parent app. This helper only writes
// complete 20 ms PCM frames to its inherited non-blocking pipe.
final class Recorder: NSObject, AVCaptureAudioDataOutputSampleBufferDelegate {
    private var pending = Data()
    private let frameBytes = 640

    func captureOutput(_ output: AVCaptureOutput, didOutput sample: CMSampleBuffer, from connection: AVCaptureConnection) {
        writeSample(sample)
    }

    func writeSample(_ sample: CMSampleBuffer) {
        guard let format = sample.formatDescription,
              let description = CMAudioFormatDescriptionGetStreamBasicDescription(format)?.pointee,
              description.mFormatID == kAudioFormatLinearPCM, description.mSampleRate == 16_000,
              description.mChannelsPerFrame == 1, description.mBitsPerChannel == 16,
              description.mFormatFlags & kAudioFormatFlagIsSignedInteger != 0,
              description.mFormatFlags & kAudioFormatFlagIsBigEndian == 0,
              let block = CMSampleBufferGetDataBuffer(sample) else { exit(5) }
        let length = CMBlockBufferGetDataLength(block)
        guard length > 0, length <= 65_536 else { return }
        var chunk = Data(count: length)
        let status = chunk.withUnsafeMutableBytes {
            CMBlockBufferCopyDataBytes(block, atOffset: 0, dataLength: length, destination: $0.baseAddress!)
        }
        guard status == kCMBlockBufferNoErr else { exit(5) }
        pending.append(chunk)
        while pending.count >= frameBytes {
            let count = pending.withUnsafeBytes { Darwin.write(STDOUT_FILENO, $0.baseAddress!, frameBytes) }
            // A slow network must not block the capture queue or build up old speech.
            if count < 0 && errno == EINTR { continue }
            if count != frameBytes && !(count < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) { exit(6) }
            pending.removeFirst(frameBytes)
        }
    }
}

#if !PIULINK_CAPTURE_TEST
@main enum Capture {
    static func main() async {
        guard CommandLine.arguments.count == 1,
              await AVCaptureDevice.requestAccess(for: .audio) else { exit(2) }
        guard let device = AVCaptureDevice.default(for: .audio), let input = try? AVCaptureDeviceInput(device: device) else { exit(3) }
        let session = AVCaptureSession()
        let output = AVCaptureAudioDataOutput()
        let recorder = Recorder()
        output.audioSettings = [
            AVFormatIDKey: kAudioFormatLinearPCM, AVSampleRateKey: 16_000,
            AVNumberOfChannelsKey: 1, AVLinearPCMBitDepthKey: 16,
            AVLinearPCMIsFloatKey: false, AVLinearPCMIsBigEndianKey: false,
            AVLinearPCMIsNonInterleaved: false,
        ]
        guard session.canAddInput(input) else { exit(3) }
        session.addInput(input)
        guard session.canAddOutput(output) else { exit(4) }
        session.addOutput(output)
        let flags = fcntl(STDOUT_FILENO, F_GETFL)
        guard flags >= 0, fcntl(STDOUT_FILENO, F_SETFL, flags | O_NONBLOCK) == 0 else { exit(6) }
        output.setSampleBufferDelegate(recorder, queue: DispatchQueue(label: "PiuLink.MicrophoneCapture"))
        session.startRunning()
        while session.isRunning {
            try? await Task.sleep(nanoseconds: 500_000_000)
            withExtendedLifetime(recorder) {}
        }
        exit(4)
    }
}
#endif
