typedef struct {
    uintptr_t (*connect)(void *, int32_t, int32_t *);
    bool (*interrupted)(void *);
    void (*wait_retry)(void *, uint32_t);
    uint8_t *(*seal)(void *, int32_t *);
    void (*release)(void *, uint8_t *);
    void (*nodelay)(void *, uintptr_t);
    int32_t (*send)(void *, uintptr_t, const uint8_t *, int32_t, int32_t *);
    int32_t (*readable)(void *, uintptr_t, int32_t, int32_t *);
    int32_t (*read)(void *, uintptr_t, uint8_t *, int32_t, int32_t *);
    bool (*finish)(void *, uintptr_t, uint8_t *, int32_t);
    void (*close)(void *, uintptr_t);
} PlClientRtspTcp;

extern int32_t pl_client_rtsp_tcp(void *, const PlClientRtspTcp *, int32_t *);

typedef struct {
    PRTSP_MESSAGE request;
    PRTSP_MESSAGE response;
} RtspTcpContext;

static uintptr_t rtspConnect(void *context, int32_t seconds, int32_t *error) {
    SOCKET socket = connectTcpSocket(&RemoteAddr, AddrLen, RtspPortNumber, seconds);
    if (socket == INVALID_SOCKET)
        *error = LastSocketError();
    return socket;
}

static bool rtspInterrupted(void *context) {
    return ConnectionInterrupted;
}

static void rtspWaitRetry(void *context, uint32_t delay) {
    PltSleepMs(delay);
}

static uint8_t *rtspSeal(void *context, int32_t *size) {
    return (uint8_t *)sealRtspMessage(((RtspTcpContext *)context)->request, size);
}

static void rtspRelease(void *context, uint8_t *buffer) {
    free(buffer);
}

static void rtspNoDelay(void *context, uintptr_t socket) {
    enableNoDelay((SOCKET)socket);
}

static int32_t rtspSend(void *context, uintptr_t socket, const uint8_t *bytes, int32_t count, int32_t *error) {
    SOCK_RET sent = send((SOCKET)socket, (const char *)bytes, count, 0);
    if (sent < 0)
        *error = LastSocketError();
    return sent;
}

static int32_t rtspReadable(void *context, uintptr_t socket, int32_t timeout, int32_t *error) {
    struct pollfd descriptor = {0};
    descriptor.fd = (SOCKET)socket;
    descriptor.events = POLLIN;
    int ready = pollSockets(&descriptor, 1, timeout);
    if (ready < 0)
        *error = LastSocketError();
    return ready;
}

static int32_t rtspRead(void *context, uintptr_t socket, uint8_t *bytes, int32_t count, int32_t *error) {
    SOCK_RET received = recv((SOCKET)socket, (char *)bytes, count, 0);
    if (received < 0)
        *error = LastSocketError();
    return received;
}

static bool rtspFinish(void *context, uintptr_t socket, uint8_t *bytes, int32_t count) {
    bool parsed = unsealRtspMessage((char *)bytes, count, ((RtspTcpContext *)context)->response);
    if (LocalAddr.ss_family == 0) {
        SOCKADDR_LEN length = sizeof(LocalAddr);
        if (getsockname((SOCKET)socket, (struct sockaddr *)&LocalAddr, &length) < 0) {
            Limelog("Failed to get local address: %d\n", LastSocketError());
            memset(&LocalAddr, 0, sizeof(LocalAddr));
        } else {
            LC_ASSERT(length == AddrLen);
        }
    }
    return parsed;
}

static void rtspClose(void *context, uintptr_t socket) {
    closeSocket((SOCKET)socket);
}

static bool transactRtspMessageTcp(PRTSP_MESSAGE request, PRTSP_MESSAGE response, int *error) {
    static const PlClientRtspTcp ops = {
        rtspConnect, rtspInterrupted, rtspWaitRetry, rtspSeal, rtspRelease,
        rtspNoDelay, rtspSend, rtspReadable, rtspRead, rtspFinish, rtspClose,
    };
    RtspTcpContext context = {request, response};
    int32_t status = pl_client_rtsp_tcp(&context, &ops, error);
    switch (status) {
    case -1: Limelog("Failed to send RTSP message: %d\n", *error); break;
    case -2: Limelog("RTSP request timed out\n"); break;
    case -3: Limelog("Failed to wait for RTSP response: %d\n", *error); break;
    case -4: Limelog("Failed to read RTSP response: %d\n", *error); break;
    case -5: Limelog("RTSP response buffer limit exceeded or allocation failed\n"); break;
    }
    return status > 0;
}
