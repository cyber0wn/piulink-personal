"""Move Windows VideoDepacketizer packet-order decisions to shared Rust policy."""


def once(text, old, new):
    count = text.count(old)
    if count != 1:
        raise RuntimeError(f"Unexpected Windows packet sequence anchor ({count} matches): {old[:72]!r}")
    return text.replace(old, new)


def video_packet_sequence(text):
    text = once(text, '#include "piulink_android_video_header_state.h"',
                '#include "piulink_android_video_header_state.h"\n#include "piulink_android_video_packet_sequence.h"')
    old = r'''    // Drop packets from a previously corrupt frame
    if (isBefore32(frameIndex, nextFrameNumber)) {
        return;
    }

    // The FEC queue can sometimes recover corrupt frames (see comments in RtpFecQueue).
    // It almost always detects them before they get to us, but in case it doesn't
    // the streamPacketIndex not matching correctly should find nearly all of the rest.
    if (isBefore24(streamPacketIndex, U24(lastPacketInStream + 1)) ||
            (!(flags & FLAG_SOF) && streamPacketIndex != U24(lastPacketInStream + 1))) {'''
    new = r'''    uint32_t packetAction = pl_android_video_packet_sequence(frameIndex, nextFrameNumber,
            streamPacketIndex, lastPacketInStream, (flags & FLAG_SOF) != 0, firstPacket);

    // Drop packets from a previously corrupt frame
    if (packetAction & PL_ANDROID_VIDEO_DROP_OLD_FRAME) {
        return;
    }

    // The FEC queue can sometimes recover corrupt frames (see comments in RtpFecQueue).
    // It almost always detects them before they get to us, but in case it doesn't
    // the streamPacketIndex not matching correctly should find nearly all of the rest.
    if (packetAction & PL_ANDROID_VIDEO_CORRUPT_STREAM_SEQUENCE) {'''
    if text.count(old) == 1:
        text = text.replace(old, new)
    elif text.count(new) != 1:
        raise RuntimeError("Unexpected Windows stale/corrupt packet decision block")

    old_gap = "        if (isBefore32(nextFrameNumber, frameIndex)) {"
    new_gap = "        if (packetAction & PL_ANDROID_VIDEO_FRAME_GAP) {"
    if text.count(old_gap) == 1:
        text = text.replace(old_gap, new_gap)
    elif text.count(new_gap) != 1:
        raise RuntimeError("Unexpected Windows frame-gap decision block")
    return text
