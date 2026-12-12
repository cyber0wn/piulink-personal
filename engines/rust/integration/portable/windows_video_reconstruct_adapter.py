"""Move Windows RtpVideoQueue FEC action selection to the Rust core."""


def video_reconstruct(text):
    include = '#include "piulink_client_video_reconstruct.h"'
    if include not in text:
        anchor = '#include "Limelight-internal.h"'
        if text.count(anchor) != 1:
            raise ValueError("Unexpected Windows RtpVideoQueue include anchor")
        text = text.replace(anchor, anchor + "\n" + include, 1)

    function = text.index("static int reconstructFrame(PRTP_VIDEO_QUEUE queue) {")
    start = text.index("    unsigned int totalPackets =", function)
    end = text.index("    unsigned char** packets = calloc(totalPackets, sizeof(unsigned char*));", start)
    replacement = r'''    unsigned int totalPackets = queue->bufferDataPackets + queue->bufferParityPackets;
    int ret;

    LC_ASSERT(totalPackets == U16(queue->bufferHighestSequenceNumber - queue->bufferLowestSequenceNumber) + 1U);

#ifdef FEC_VALIDATION_MODE
    const bool validation = true;
#else
    const bool validation = false;
#endif
    const PlClientVideoReconstructPlan plan = pl_client_video_reconstruct_plan(
        queue->bufferDataPackets, queue->bufferParityPackets,
        queue->pendingFecBlockList.count, queue->missingPackets,
        queue->reportedLostFrame, queue->receivedOosData, queue->fecPercentage,
        queue->receivedDataPackets, AppVersionQuad[0], validation);
    const unsigned int neededPackets = plan.needed_packets;

    LC_ASSERT(totalPackets - neededPackets <= queue->bufferParityPackets);

    if (plan.action == PL_CLIENT_VIDEO_RECONSTRUCT_PREDICT_LOSS) {
        notifyFrameLost(queue->currentFrameNumber, true);
        queue->reportedLostFrame = true;
        return -1;
    }
    if (plan.action == PL_CLIENT_VIDEO_RECONSTRUCT_WAIT) {
        if (!queue->reportedLostFrame && !queue->receivedOosData) {
            LC_ASSERT(neededPackets - queue->pendingFecBlockList.count <=
                    U16(queue->bufferHighestSequenceNumber - queue->receivedHighestSequenceNumber));
        }
        return -1;
    }

    // A prior speculative loss report may be contradicted by late out-of-order
    // data. Keep this native side effect and cooldown timestamp adjacent to the
    // policy result because they belong to the pinned queue's recovery state.
    LC_ASSERT(queue->missingPackets <= queue->bufferParityPackets);
    LC_ASSERT(!queue->reportedLostFrame || queue->receivedOosData);
    if (queue->reportedLostFrame && !queue->receivedOosData) {
        queue->receivedOosData = true;
        queue->lastOosFramePresentationTimestamp = queue->pendingFecBlockList.head->presentationTimeMs;
        Limelog("Leaving speculative RFI mode due to incorrect loss prediction of frame %u\n",
                queue->currentFrameNumber);
    }

    if (plan.action == PL_CLIENT_VIDEO_RECONSTRUCT_COMPLETE_WITHOUT_FEC) {
        return 0;
    }
    if (plan.action == PL_CLIENT_VIDEO_RECONSTRUCT_FEC_UNSUPPORTED) {
        Limelog("FEC recovery not supported on Gen %d servers\n", AppVersionQuad[0]);
        return -1;
    }
    LC_ASSERT(plan.action == PL_CLIENT_VIDEO_RECONSTRUCT_RUN_FEC);

    reed_solomon* rs = NULL;
'''
    text = text[:start] + replacement + text[end:]

    # Verify removed C decision blocks were the exact expected ones. Their
    # predicates are represented by the Rust plan action above.
    if "if (queue->pendingFecBlockList.count < neededPackets)" in text:
        raise ValueError("Native FEC readiness branch was not replaced")
    if "reed_solomon_new(queue->bufferDataPackets" not in text:
        raise ValueError("Unexpected reconstruction body after policy hook")
    return text
