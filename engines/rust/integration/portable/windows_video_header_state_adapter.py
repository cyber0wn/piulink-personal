"""Move Windows modern frame-header state effects to the shared Rust policy."""


def once(text, old, new):
    count = text.count(old)
    if count != 1:
        raise RuntimeError(f"Unexpected Windows frame-header anchor ({count} matches): {old[:72]!r}")
    return text.replace(old, new)


def video_header_state(text):
    text = once(text, '#include "piulink_android_video_recovery.h"',
                '#include "piulink_android_video_recovery.h"\n#include "piulink_android_video_header_state.h"')
    old = r'''            switch (header.kind) {
            case 1: // Normal P-frame
                break;
            case 2: // IDR frame
                // For other codecs, we trust the frame header rather than parsing the bitstream
                // to determine if a given frame is an IDR frame.
                if (!(NegotiatedVideoFormat & (VIDEO_FORMAT_MASK_H264 | VIDEO_FORMAT_MASK_H265))) {
                    waitingForIdrFrame = false;
                    waitingForNextSuccessfulFrame = false;
                    frameType = FRAME_TYPE_IDR;
                }
                // Fall-through
            case 4: // Intra-refresh
            case 5: // P-frame with reference frames invalidated
                if (waitingForRefInvalFrame) {
                    Limelog("Next post-invalidation frame is: %d (%s-frame)\n",
                            frameIndex,
                            header.kind == 5 ? "P" : "I");
                    waitingForRefInvalFrame = false;
                    waitingForNextSuccessfulFrame = false;
                }
                break;
            case 104: // Sunshine hardcoded header
                break;
            default:
                Limelog("Unrecognized frame type: %d", header.kind);
                LC_ASSERT_VT(false);
                break;
            }'''
    new = r'''            uint32_t headerAction = pl_android_video_header_state(header.kind,
                    (NegotiatedVideoFormat & (VIDEO_FORMAT_MASK_H264 | VIDEO_FORMAT_MASK_H265)) != 0,
                    waitingForRefInvalFrame);
            if (!(headerAction & PL_ANDROID_VIDEO_RECOGNIZED_KIND)) {
                // Match the pinned Windows C diagnostic's signed raw char.
                Limelog("Unrecognized frame type: %d", (int)(int8_t)header.kind);
                LC_ASSERT_VT(false);
            }
            if (headerAction & PL_ANDROID_VIDEO_CLEAR_IDR_WAIT) waitingForIdrFrame = false;
            if (headerAction & PL_ANDROID_VIDEO_CLEAR_RFI_WAIT) waitingForRefInvalFrame = false;
            if (headerAction & PL_ANDROID_VIDEO_CLEAR_NEXT_SUCCESS_WAIT) waitingForNextSuccessfulFrame = false;
            if (headerAction & PL_ANDROID_VIDEO_SET_FRAME_IDR) frameType = FRAME_TYPE_IDR;
            if (headerAction & PL_ANDROID_VIDEO_RFI_SATISFIED) {
                Limelog("Next post-invalidation frame is: %d (%s-frame)\n",
                        frameIndex, header.kind == 5 ? "P" : "I");
            }'''
    if text.count(old) == 1:
        return text.replace(old, new)
    if text.count(new) != 1:
        raise RuntimeError("Unexpected Windows modern frame-header state dispatch")
    return text
