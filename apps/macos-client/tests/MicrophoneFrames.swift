import AVFoundation
import CoreMedia
import Foundation

// Pipe stdout to a file. Four uneven, genuine CoreMedia buffers should emerge
// as six intact 20 ms frames carrying the original little-endian samples.
@main enum MicrophoneFrames {
    static func main() {
        let recorder = Recorder()
        let format = AVAudioFormat(commonFormat: .pcmFormatInt16, sampleRate: 16_000, channels: 1, interleaved: true)!
        var offset = 0
        for count in [100, 800, 20, 1000] {
            let length = count * 2
            let data = Data((offset..<offset + length).map { UInt8($0 % 127) })
            offset += length
            var block: CMBlockBuffer?
            precondition(CMBlockBufferCreateWithMemoryBlock(allocator: nil, memoryBlock: nil, blockLength: length,
                blockAllocator: kCFAllocatorDefault, customBlockSource: nil, offsetToData: 0, dataLength: length,
                flags: 0, blockBufferOut: &block) == 0)
            let replaced = data.withUnsafeBytes {
                CMBlockBufferReplaceDataBytes(with: $0.baseAddress!, blockBuffer: block!, offsetIntoDestination: 0, dataLength: length)
            }
            precondition(replaced == 0)
            var sample: CMSampleBuffer?
            precondition(CMAudioSampleBufferCreateReadyWithPacketDescriptions(allocator: nil, dataBuffer: block!,
                formatDescription: format.formatDescription, sampleCount: count, presentationTimeStamp: .zero,
                packetDescriptions: nil, sampleBufferOut: &sample) == 0)
            recorder.writeSample(sample!)
        }
    }
}
