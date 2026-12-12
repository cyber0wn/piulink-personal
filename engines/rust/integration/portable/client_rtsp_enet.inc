typedef struct {
    ENetPacket *owner;
    const uint8_t *bytes;
    size_t length;
} PlRtspEnetPacket;

typedef struct {
    uint8_t *(*serialize)(void *, int32_t *);
    void (*freeSerialized)(uint8_t *);
    ENetPacket *(*createPacket)(const uint8_t *, size_t);
    bool (*queue)(ENetPacket *);
    void (*flush)(void);
    bool (*receive)(uint32_t, PlRtspEnetPacket *, int32_t *);
    void (*destroyPacket)(ENetPacket *);
    bool (*parse)(void *, uint8_t *, int32_t);
} PlRtspEnetOperations;

extern int32_t pl_client_rtsp_enet(void *, const PlRtspEnetOperations *,
                                 const uint8_t *, int32_t, bool, bool, int32_t *);

typedef struct {
    PRTSP_MESSAGE request;
    PRTSP_MESSAGE response;
} RtspEnetContext;

static uint8_t *rtspEnetSerialize(void *context, int32_t *len) {
    RTSP_MESSAGE header = *(((RtspEnetContext *)context)->request);
    header.payload = NULL;
    header.payloadLength = 0;
    return (uint8_t *)serializeRtspMessage(&header, len);
}

static void rtspEnetFreeSerialized(uint8_t *buffer) {
    free(buffer);
}

static ENetPacket *rtspEnetCreatePacket(const uint8_t *bytes, size_t len) {
    return enet_packet_create(bytes, len, ENET_PACKET_FLAG_RELIABLE);
}

static bool rtspEnetQueue(ENetPacket *packet) {
    return enet_peer_send(peer, 0, packet) >= 0;
}

static void rtspEnetFlush(void) {
    enet_host_flush(client);
}

static bool rtspEnetReceive(uint32_t timeout, PlRtspEnetPacket *packet, int32_t *socketError) {
    ENetEvent event;
    if (serviceEnetHost(client, &event, timeout) <= 0 || event.type != ENET_EVENT_TYPE_RECEIVE) {
        *socketError = LastSocketFail();
        return false;
    }
    packet->owner = event.packet;
    packet->bytes = event.packet->data;
    packet->length = event.packet->dataLength;
    return true;
}

static bool rtspEnetParse(void *context, uint8_t *data, int32_t len) {
    return parseRtspMessage(((RtspEnetContext *)context)->response, (char *)data, len) == RTSP_ERROR_SUCCESS;
}

static bool transactRtspMessageEnet(PRTSP_MESSAGE request, PRTSP_MESSAGE response, bool expectingPayload, int *error) {
    static const PlRtspEnetOperations ops = {
        rtspEnetSerialize, rtspEnetFreeSerialized, rtspEnetCreatePacket,
        rtspEnetQueue, rtspEnetFlush, rtspEnetReceive, enet_packet_destroy, rtspEnetParse,
    };
    RtspEnetContext context = {request, response};
    int socketError = 0;
    *error = -1;
    int status = pl_client_rtsp_enet(&context, &ops, (const uint8_t *)request->payload, request->payloadLength,
                                    expectingPayload, encryptedRtspEnabled, &socketError);
    switch (status) {
    case -1: Limelog("Failed to receive RTSP reply: %d\n", socketError); break;
    case -2: Limelog("Failed to receive RTSP reply payload: %d\n", socketError); break;
    case -3: Limelog("Failed to allocate RTSP response buffer\n"); break;
    case -4: Limelog("Failed to extend RTSP response buffer\n"); break;
    case -5: Limelog("Failed to parse RTSP response\n"); break;
    case -6: Limelog("Encrypted RTSP requires TCP\n"); break;
    }
    return status > 0;
}
