#include <stddef.h>

typedef char PlInputWorkerLayoutCheck[
    sizeof(NV_INPUT_HEADER) == 8 && sizeof(NV_MULTI_CONTROLLER_PACKET) == 34 &&
    offsetof(NV_MULTI_CONTROLLER_PACKET, controllerNumber) == 10 &&
    offsetof(SS_PEN_PACKET, eventType) == 8 && offsetof(SS_PEN_PACKET, penButtons) == 10 &&
    sizeof(SS_CONTROLLER_MOTION_PACKET) == 24 &&
    offsetof(SS_CONTROLLER_MOTION_PACKET, controllerNumber) == 8 &&
    offsetof(SS_CONTROLLER_MOTION_PACKET, motionType) == 9 &&
    offsetof(SS_CONTROLLER_MOTION_PACKET, x) == 12 &&
    offsetof(NV_UNICODE_PACKET, text) == 8 && MAX_GAMEPADS == 16 && MAX_MOTION_EVENTS == 2 &&
    CONTROLLER_BATCHING_INTERVAL_MS == 1 && MOUSE_BATCHING_INTERVAL_MS == 1 &&
    PEN_BATCHING_INTERVAL_MS == 1 ? 1 : -1];

// Keep holder allocation, synchronization and network calls native. The
// shared Rust worker owns dequeued holders and drives the send order.
typedef struct {
    bool (*interrupted)(void);
    uint64_t (*now)(void);
    void (*sleep)(uint32_t);
    void (*flush)(void);
    bool (*pendingControl)(void);
    bool (*queued)(void);
    PPACKET_HOLDER (*wait)(void);
    PPACKET_HOLDER (*peek)(void);
    PPACKET_HOLDER (*poll)(void);
    uint8_t *(*packet)(PPACKET_HOLDER, size_t *);
    void (*release)(PPACKET_HOLDER);
    bool (*send)(PPACKET_HOLDER, bool);
    bool (*relative)(PPACKET_HOLDER, bool *);
    void (*absolute)(PPACKET_HOLDER);
    void (*motion)(uint8_t, uint8_t, float *);
    void (*reliable)(PPACKET_HOLDER, bool);
    bool (*text)(PPACKET_HOLDER, const uint8_t *, size_t, bool);
    void (*invalidText)(uint8_t);
} PlClientInputOps;

extern void pl_android_input_worker(bool, const PlClientInputOps *);

static bool inputWorkerInterrupted(void) {
    return PltIsThreadInterrupted(&inputSendThread);
}

static void inputWorkerSleep(uint32_t millis) {
    PltSleepMs((int)millis);
}

static bool inputWorkerQueued(void) {
    return LbqGetItemCount(&packetQueue) > 0;
}

static PPACKET_HOLDER inputWorkerWait(void) {
    void *holder;
    return LbqWaitForQueueElement(&packetQueue, &holder) == LBQ_SUCCESS ? holder : NULL;
}

static PPACKET_HOLDER inputWorkerPeek(void) {
    void *holder;
    return LbqPeekQueueElement(&packetQueue, &holder) == LBQ_SUCCESS ? holder : NULL;
}

static PPACKET_HOLDER inputWorkerPoll(void) {
    void *holder;
    return LbqPollQueueElement(&packetQueue, &holder) == LBQ_SUCCESS ? holder : NULL;
}

static uint8_t *inputWorkerPacket(PPACKET_HOLDER holder, size_t *length) {
    *length = PACKET_SIZE(holder);
    return (uint8_t *)&holder->packet;
}

static bool inputWorkerRelative(PPACKET_HOLDER holder, bool *more) {
    PltLockMutex(&batchedInputMutex);
    bool hasMotion = currentRelativeMouseState.deltaX != 0 || currentRelativeMouseState.deltaY != 0;
    if (hasMotion) {
        *more = pl_pointer_relative((uint8_t *)&holder->packet.mouseMoveRel,
            &currentRelativeMouseState.deltaX, &currentRelativeMouseState.deltaY, AppVersionQuad[0] >= 5);
    }
    else {
        currentRelativeMouseState.dirty = false;
    }
    PltUnlockMutex(&batchedInputMutex);
    return hasMotion;
}

static void inputWorkerAbsolute(PPACKET_HOLDER holder) {
    PltLockMutex(&batchedInputMutex);
    pl_pointer_absolute((uint8_t *)&holder->packet.mouseMoveAbs,
        currentAbsoluteMouseState.x, currentAbsoluteMouseState.y,
        currentAbsoluteMouseState.width, currentAbsoluteMouseState.height);
    currentAbsoluteMouseState.dirty = false;
    PltUnlockMutex(&batchedInputMutex);
}

static void inputWorkerMotion(uint8_t controller, uint8_t motion, float *axes) {
    PltLockMutex(&batchedInputMutex);
    axes[0] = currentGamepadSensorState[controller][motion - 1].x;
    axes[1] = currentGamepadSensorState[controller][motion - 1].y;
    axes[2] = currentGamepadSensorState[controller][motion - 1].z;
    currentGamepadSensorState[controller][motion - 1].dirty = false;
    PltUnlockMutex(&batchedInputMutex);
}

static void inputWorkerReliable(PPACKET_HOLDER holder, bool reliable) {
    holder->enetPacketFlags = reliable ? ENET_PACKET_FLAG_RELIABLE : 0;
}

static bool inputWorkerText(PPACKET_HOLDER holder, const uint8_t *bytes, size_t length, bool more) {
    PACKET_HOLDER splitPacket = *holder;
    splitPacket.packet.unicode.header.size = BE32((uint32_t)(sizeof(uint32_t) + length));
    memcpy(splitPacket.packet.unicode.text, bytes, length);
    return sendInputPacket(&splitPacket, more);
}

static void inputWorkerInvalidText(uint8_t first) {
    Limelog("Invalid unicode code point starting byte: %02x\n", first);
}

static void inputSendThreadProc(void *context) {
    (void)context;
    static const PlClientInputOps ops = {
        inputWorkerInterrupted, PltGetMillis, inputWorkerSleep, flushInputOnControlStream,
        isControlDataInTransit, inputWorkerQueued, inputWorkerWait, inputWorkerPeek,
        inputWorkerPoll, inputWorkerPacket, freePacketHolder, sendInputPacket,
        inputWorkerRelative, inputWorkerAbsolute, inputWorkerMotion, inputWorkerReliable,
        inputWorkerText, inputWorkerInvalidText,
    };
    pl_android_input_worker(AppVersionQuad[0] >= 5, &ops);
}
