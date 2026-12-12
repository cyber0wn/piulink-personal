"""Reuse the shared video frame-drop policy in Windows VideoDepacketizer."""


def once(text, old, new):
    count = text.count(old)
    if count != 1:
        raise RuntimeError(f"Unexpected Windows frame recovery anchor ({count} matches): {old[:72]!r}")
    return text.replace(old, new)


def video_recovery(text):
    text = once(text, '#include "piulink_frame_header.h"',
                '#include "piulink_frame_header.h"\n#include "piulink_android_video_recovery.h"')
    start = text.index("// Cleanup frame state and set that we're waiting for an IDR Frame\nstatic void dropFrameState(void) {")
    end = text.index("\n// Cleanup the list of decode units", start)
    original = text[start:end]
    if ("consecutiveFrameDrops == CONSECUTIVE_DROP_LIMIT" not in original and
            "pl_android_video_drop_frame_policy(" not in original):
        raise RuntimeError("Unexpected Windows consecutive drop policy")
    replacement = r'''// Cleanup frame state and set that we're waiting for an IDR Frame
static void dropFrameState(void) {
    // This may only be called at frame boundaries
    LC_ASSERT(!decodingFrame);

    // We're dropping frame state now
    dropStatePending = false;

    uint32_t action = pl_android_video_drop_frame_policy(
            strictIdrFrameWait, idrFrameProcessed, waitingForIdrFrame,
            &consecutiveFrameDrops, CONSECUTIVE_DROP_LIMIT);
    if (action & PL_ANDROID_VIDEO_WAIT_FOR_IDR) {
        waitingForIdrFrame = true;
    }
    if (action & PL_ANDROID_VIDEO_WAIT_FOR_RFI) {
        waitingForRefInvalFrame = true;
    }
    if (action & PL_ANDROID_VIDEO_REQUEST_IDR) {
        Limelog("Reached consecutive drop limit\n");
        LiRequestIdrFrame();
    }

    cleanupFrameState();
}
'''
    text = text[:start] + replacement + text[end:]
    return text
