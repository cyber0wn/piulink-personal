import AudioToolbox

@main
private enum SurroundLayout {
    static func main() {
        guard #available(macOS 14.2, *) else { return }
        precondition(order(for: kAudioChannelLayoutTag_MPEG_5_1_D) == [1, 2, 0, 5, 3, 4])
        precondition(order(for: kAudioChannelLayoutTag_MPEG_7_1_C) == [0, 1, 2, 3, 6, 7, 4, 5])
        precondition(order(for: kAudioChannelLayoutTag_WAVE_7_1) == Array(0..<8))
        precondition(order(for: kAudioChannelLayoutTag_UseChannelBitmap, bitmap: 0x63f) == Array(0..<8))
        precondition(order(for: kAudioChannelLayoutTag_MPEG_7_1_A) == nil)
        precondition(order(for: kAudioChannelLayoutTag_MPEG_5_1_D, reportedSize: 8) == nil)
        print("PASS Core Audio 5.1 and 7.1 tag/bitmap mapping, bounds, and rejection of unsupported speakers")
    }

    @available(macOS 14.2, *)
    private static func order(for tag: AudioChannelLayoutTag, bitmap: UInt32 = 0,
                              reportedSize: UInt32 = 12) -> [Int]? {
        var size = reportedSize
        let labels = SurroundCapture.layout(size: &size, get: { _, header in
            header.storeBytes(of: tag, as: UInt32.self)
            header.storeBytes(of: bitmap, toByteOffset: 4, as: UInt32.self)
            header.storeBytes(of: UInt32(0), toByteOffset: 8, as: UInt32.self)
            return noErr
        })
        return labels.flatMap(SurroundCapture.gameStreamOrder)
    }
}
