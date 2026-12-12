typedef struct {
    bool (*stopped)(void);
    int32_t (*fec)(void);
    bool (*send)(uint16_t, const uint8_t *, uint16_t, bool);
    void (*sleep)(uint32_t);
} PlFeedbackOps;

typedef bool (*PlSendUrgent)(uint16_t, const void *, uint16_t);

extern bool pl_client_loss_feedback(bool, bool, uint16_t, const PlFeedbackOps *, uint32_t (*)(void));
extern bool pl_client_request_idr(bool, uint32_t, uint16_t, uint16_t, const void *, uint16_t, PlSendUrgent);
extern bool pl_client_request_invalidation(uint32_t, uint32_t, uint16_t, PlSendUrgent);

static bool feedbackStopped(void) {
    return PltIsThreadInterrupted(&lossStatsThread);
}

static void feedbackSleep(uint32_t ms) {
    PltSleepMsInterruptible(&lossStatsThread, ms);
}

static uint32_t feedbackLastComplete(void) {
    return lastGoodFrame;
}

static int32_t sendQueuedFec(void) {
    PQUEUED_FRAME_FEC_STATUS queuedFrameStatus;
    LC_ASSERT(peer != NULL);
    if (LbqPollQueueElement(&frameFecStatusQueue, (void **)&queuedFrameStatus) != LBQ_SUCCESS) {
        return 0;
    }
    bool sent = sendMessageEnet(SS_FRAME_FEC_PTYPE, sizeof(queuedFrameStatus->fecStatus),
                                &queuedFrameStatus->fecStatus, CTRL_CHANNEL_GENERIC,
                                ENET_PACKET_FLAG_UNSEQUENCED,
                                LbqGetItemCount(&frameFecStatusQueue) > 0);
    if (!sent) {
        Limelog("Loss Stats: Sending frame FEC status message failed: %d\n", (int)LastSocketError());
        ListenerCallbacks.connectionTerminated(LastSocketFail());
    }
    free(queuedFrameStatus);
    return sent ? 1 : -1;
}

static bool sendFeedback(uint16_t type, const uint8_t *data, uint16_t size, bool reliable) {
    bool sent = sendMessageAndForget(type, size, data, CTRL_CHANNEL_GENERIC,
                                     reliable ? ENET_PACKET_FLAG_RELIABLE : 0, false);
    if (!sent) {
        Limelog("Loss Stats: Transaction failed: %d\n", (int)LastSocketError());
        ListenerCallbacks.connectionTerminated(LastSocketFail());
    }
    return sent;
}

static void lossStatsThreadFunc(void* context) {
    LC_ASSERT(usePeriodicPing || !IS_SUNSHINE());
    LC_ASSERT(usePeriodicPing || payloadLengths[IDX_LOSS_STATS] == 32);
    static const PlFeedbackOps operations = {
        feedbackStopped, sendQueuedFec, sendFeedback, feedbackSleep,
    };
    pl_client_loss_feedback(usePeriodicPing, IS_SUNSHINE(), packetTypes[IDX_LOSS_STATS],
                            &operations, feedbackLastComplete);
}

static bool sendUrgent(uint16_t type, const void *data, uint16_t size) {
    return sendMessageAndDiscardReply(type, size, data, CTRL_CHANNEL_URGENT,
                                     ENET_PACKET_FLAG_RELIABLE, false);
}

static void requestIdrFrame(void) {
    if (!pl_client_request_idr(supportsIdrFrameRequest, supportsIdrFrameRequest ? 0 : lastSeenFrame,
                               packetTypes[IDX_REQUEST_IDR_FRAME], packetTypes[IDX_INVALIDATE_REF_FRAMES],
                               preconstructedPayloads[IDX_REQUEST_IDR_FRAME],
                               payloadLengths[IDX_REQUEST_IDR_FRAME], sendUrgent)) {
        Limelog("Request IDR Frame: Transaction failed: %d\n", (int)LastSocketError());
        ListenerCallbacks.connectionTerminated(LastSocketFail());
        return;
    }
    Limelog("IDR frame request sent\n");
}

static void requestInvalidateReferenceFrames(uint32_t startFrame, uint32_t endFrame) {
    LC_ASSERT(startFrame <= endFrame);
    LC_ASSERT(isReferenceFrameInvalidationEnabled());
    if (!pl_client_request_invalidation(startFrame, endFrame, packetTypes[IDX_INVALIDATE_REF_FRAMES],
                                       sendUrgent)) {
        Limelog("Request Invaldiate Reference Frames: Transaction failed: %d\n", (int)LastSocketError());
        ListenerCallbacks.connectionTerminated(LastSocketFail());
        return;
    }
    Limelog("Invalidate reference frame request sent (%d to %d)\n", startFrame, endFrame);
}
