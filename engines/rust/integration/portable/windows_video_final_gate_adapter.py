"""Move Windows final-packet video acceptance decisions to shared Rust policy."""


def once(text, old, new):
    count = text.count(old)
    if count != 1:
        raise RuntimeError(f"Unexpected Windows final-frame gate anchor ({count} matches): {old[:72]!r}")
    return text.replace(old, new)


def video_final_gate(text):
    text = once(text, '#include "piulink_android_video_packet_sequence.h"',
                '#include "piulink_android_video_packet_sequence.h"\n#include "piulink_android_video_final_gate.h"')
    old = r'''    if (lastPacket) {
        // Move on to the next frame
        decodingFrame = false;
        nextFrameNumber = frameIndex + 1;

        // If we can't submit this frame due to a discontinuity in the bitstream,
        // inform the host (if needed) and drop the data.
        if (waitingForIdrFrame || waitingForRefInvalFrame) {
            // IDR wait takes priority over RFI wait (and an IDR frame will satisfy both)
            if (waitingForIdrFrame) {
                Limelog("Waiting for IDR frame\n");

                // We wait for the first fully received frame after a loss to approximate
                // detection of the recovery of the network. Requesting an IDR frame while
                // the network is unstable will just contribute to congestion collapse.
                if (waitingForNextSuccessfulFrame) {
                    LiRequestIdrFrame();
                }
            }
            else {
                // If we need an RFI frame first, then drop this frame
                // and update the reference frame invalidation window.
                Limelog("Waiting for RFI frame\n");
                connectionDetectedFrameLoss(startFrameNumber, frameIndex);
            }

            waitingForNextSuccessfulFrame = false;
            dropFrameState();
            return;
        }

        LC_ASSERT(!waitingForNextSuccessfulFrame);

        // Carry out any pending state drops. We can't just do this
        // arbitrarily in the middle of processing a frame because
        // may cause the depacketizer state to become corrupted. For
        // example, if we drop state after the first packet, the
        // depacketizer will next try to process a non-SOF packet,
        // and cause it to assert.
        if (dropStatePending) {
            if (nalChainHead && frameType == FRAME_TYPE_IDR) {
                // Don't drop the frame state if this frame is an IDR frame itself,
                // otherwise we'll lose this IDR frame without another in flight
                // and have to wait until we hit our consecutive drop limit to
                // request a new one (potentially several seconds).
                dropStatePending = false;
            }
            else {
                dropFrameState();
                return;
            }
        }

        reassembleFrame(frameIndex);
    }'''
    new = r'''    if (lastPacket) {
        uint32_t finalAction = pl_android_video_final_gate(waitingForIdrFrame,
                waitingForRefInvalFrame, waitingForNextSuccessfulFrame,
                dropStatePending, nalChainHead != NULL, frameType == FRAME_TYPE_IDR);

        // Move on to the next frame
        decodingFrame = false;
        nextFrameNumber = frameIndex + 1;

        if (finalAction & PL_ANDROID_VIDEO_FINAL_WAIT_FOR_IDR) {
            Limelog("Waiting for IDR frame\n");
            if (finalAction & PL_ANDROID_VIDEO_FINAL_REQUEST_IDR) {
                LiRequestIdrFrame();
            }
        }
        else if (finalAction & PL_ANDROID_VIDEO_FINAL_WAIT_FOR_RFI) {
            Limelog("Waiting for RFI frame\n");
            connectionDetectedFrameLoss(startFrameNumber, frameIndex);
        }

        if (finalAction & PL_ANDROID_VIDEO_FINAL_DISCARD_FRAME) {
            waitingForNextSuccessfulFrame = false;
            dropFrameState();
            return;
        }

        LC_ASSERT(!waitingForNextSuccessfulFrame);

        if (finalAction & PL_ANDROID_VIDEO_FINAL_PRESERVE_IDR_STATE) {
            dropStatePending = false;
        }
        else if (finalAction & PL_ANDROID_VIDEO_FINAL_DROP_FRAME_STATE) {
            dropFrameState();
            return;
        }

        reassembleFrame(frameIndex);
    }'''
    if text.count(old) == 1:
        return text.replace(old, new)
    if text.count(new) != 1:
        raise RuntimeError("Unexpected Windows final-packet frame gate")
    return text
