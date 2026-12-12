"""Move Windows RTP video frame/FEC-block transition policy to Rust."""


def once(text, old, new):
    count = text.count(old)
    if count != 1:
        raise ValueError(f"Unexpected Windows video transition anchor ({count} matches): {old[:78]!r}")
    return text.replace(old, new)


def video_transition(text):
    reconstruct_header = '#include "piulink_client_video_reconstruct.h"'
    transition_header = '#include "piulink_client_video_transition.h"'
    if text.count(reconstruct_header) != 1:
        raise ValueError("Video reconstruction policy must run before transition adapter")
    if transition_header not in text:
        text = once(text, reconstruct_header, reconstruct_header + "\n" + transition_header)

    text = once(
        text,
        """    if (nvPacket->frameIndex == queue->currentFrameNumber && fecCurrentBlockNumber < queue->multiFecCurrentBlockNumber) {
        // Reject FEC blocks behind our current block number
        return RTPF_RET_REJECTED;
    }
""",
        """    uint8_t expectedFecBlockNumber = (queue->currentFrameNumber == nvPacket->frameIndex ? queue->multiFecCurrentBlockNumber : 0);
    int transition = pl_client_video_transition(queue->currentFrameNumber, nvPacket->frameIndex,
            queue->multiFecCurrentBlockNumber, fecCurrentBlockNumber,
            queue->pendingFecBlockList.count, queue->multiFecLastBlockNumber);
    if (transition == PL_CLIENT_VIDEO_REJECT_OLD_BLOCK) {
        return RTPF_RET_REJECTED;
    }
""")
    text = once(
        text,
        """    if (queue->pendingFecBlockList.count == 0 || queue->currentFrameNumber != nvPacket->frameIndex ||
            queue->multiFecCurrentBlockNumber != fecCurrentBlockNumber) {""",
        "    if (transition != PL_CLIENT_VIDEO_CONTINUE_BLOCK) {")
    text = once(
        text,
        """                if (queue->currentFrameNumber == nvPacket->frameIndex) {
                    // Discard any unsubmitted buffers from the previous frame""",
        """                if (transition == PL_CLIENT_VIDEO_SKIP_MISSED_MULTI_BLOCK) {
                    // Discard any unsubmitted buffers from the previous frame""")
    text = once(
        text,
        """        uint8_t expectedFecBlockNumber = (queue->currentFrameNumber == nvPacket->frameIndex ? queue->multiFecCurrentBlockNumber : 0);
        if (fecCurrentBlockNumber != expectedFecBlockNumber) {""",
        "        if (transition == PL_CLIENT_VIDEO_SKIP_MISSING_BLOCKS) {")
    text = once(
        text,
        """            if (queue->currentFrameNumber + 1 != nvPacket->frameIndex || !queue->reportedLostFrame) {""",
        """            if (pl_client_video_should_report_gap(queue->currentFrameNumber,
                    nvPacket->frameIndex, queue->reportedLostFrame)) {""")
    return text
