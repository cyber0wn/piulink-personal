typedef struct {
    int32_t major, minor, patch, bitrate, channels;
    bool slowOpus, remote;
} PlRtspHandshakeConfiguration;

typedef struct {
    void (*prepare)(void *, bool, int32_t, bool);
    int32_t (*openEnet)(void);
    int32_t (*exchange)(void *, int32_t, const char *);
    void (*cleanup)(void);
} PlRtspHandshakeOperations;

extern int32_t pl_client_rtsp_handshake(void *, const PlRtspHandshakeConfiguration *,
                                        const PlRtspHandshakeOperations *);

enum {
    PL_RTSP_OPTIONS, PL_RTSP_DESCRIBE, PL_RTSP_AUDIO, PL_RTSP_VIDEO,
    PL_RTSP_CONTROL, PL_RTSP_ANNOUNCE, PL_RTSP_PLAY_ALL, PL_RTSP_PLAY_VIDEO,
    PL_RTSP_PLAY_AUDIO,
};

typedef struct {
    uint32_t videoFormat, featureFlags, encryptionSupported, encryptionRequested;
    bool referenceFrameInvalidation;
} PlRtspDescription;

typedef struct {
    const char *session;
    size_t sessionLength;
    uint32_t connectData;
    uint16_t port;
    bool portFromHeader;
    unsigned char ping[16];
} PlRtspSetupMetadata;

extern bool pl_client_rtsp_description(const uint8_t *, int32_t, uint32_t, uint32_t,
                                       PlRtspDescription *);
extern void pl_client_rtsp_setup_metadata(int32_t, const char *, const char *, const char *,
                                         PlRtspSetupMetadata *);

typedef char PlRtspPingSizeCheck[
    sizeof(AudioPingPayload.payload) == sizeof(((PlRtspSetupMetadata *)0)->ping) &&
    sizeof(VideoPingPayload.payload) == sizeof(((PlRtspSetupMetadata *)0)->ping) ? 1 : -1];

static int32_t rtspDescribeEffects(void *context, PRTSP_MESSAGE response) {
    PSERVER_INFORMATION serverInfo = context;
    PlRtspDescription description;
    if (!pl_client_rtsp_description((const uint8_t *)response->payload, response->payloadLength,
                                     StreamConfig.supportedVideoFormats, serverInfo->serverCodecModeSupport,
                                     &description)) {
        Limelog("RTSP DESCRIBE is missing its SDP payload\n");
        return -1;
    }
    NegotiatedVideoFormat = description.videoFormat;
    if ((NegotiatedVideoFormat & VIDEO_FORMAT_MASK_H264) &&
            (StreamConfig.width > 4096 || StreamConfig.height > 4096)) {
        Limelog("WARNING: Host PC doesn't support HEVC. Streaming at resolutions above 4K using H.264 will likely fail!\n");
    }
    ReferenceFrameInvalidationSupported = description.referenceFrameInvalidation;
    if (!ReferenceFrameInvalidationSupported)
        Limelog("Reference frame invalidation is not supported by this host\n");
    SunshineFeatureFlags = description.featureFlags;
    EncryptionFeaturesSupported = description.encryptionSupported;
    EncryptionFeaturesRequested = description.encryptionRequested;
    EncryptionFeaturesEnabled = 0;
    return parseOpusConfigurations(response);
}

static void rtspCommitPort(uint16_t *port, const PlRtspSetupMetadata *metadata, const char *name) {
    LC_ASSERT(*port == 0);
    *port = metadata->port;
    Limelog("%s port: %u%s\n", name, *port, metadata->portFromHeader ? "" : " (RTSP parsing failed)");
}

static int32_t rtspSetupEffects(int32_t step, PRTSP_MESSAGE response) {
    const char *session = step == PL_RTSP_AUDIO ? getOptionContent(response->options, "Session") : NULL;
    PlRtspSetupMetadata metadata;
    pl_client_rtsp_setup_metadata(step, getOptionContent(response->options, "Transport"),
        getOptionContent(response->options, step == PL_RTSP_CONTROL ? "X-SS-Connect-Data" : "X-SS-Ping-Payload"),
        session, &metadata);

    if (step == PL_RTSP_CONTROL) {
        ControlConnectData = metadata.connectData;
        rtspCommitPort(&ControlPortNumber, &metadata, "Control");
        return 0;
    }
    if (step == PL_RTSP_VIDEO) {
        memset(&VideoPingPayload, 0, sizeof(VideoPingPayload));
        memcpy(VideoPingPayload.payload, metadata.ping, sizeof(metadata.ping));
        rtspCommitPort(&VideoPortNumber, &metadata, "Video");
        return 0;
    }

    rtspCommitPort(&AudioPortNumber, &metadata, "Audio");
    memset(&AudioPingPayload, 0, sizeof(AudioPingPayload));
    memcpy(AudioPingPayload.payload, metadata.ping, sizeof(metadata.ping));
    // Audio was initialized before RTSP. Publish the port even when the next
    // step fails because the response omitted a usable session ID.
    notifyAudioPortNegotiationComplete();
    if (session == NULL) {
        Limelog("RTSP SETUP streamid=audio is missing session attribute\n");
        return -1;
    }
    sessionIdString = metadata.session != NULL ? malloc(metadata.sessionLength + 1) : NULL;
    if (sessionIdString == NULL) {
        Limelog("Failed to duplicate session ID string\n");
        return -1;
    }
    memcpy(sessionIdString, metadata.session, metadata.sessionLength);
    sessionIdString[metadata.sessionLength] = '\0';
    hasSessionId = true;
    return 0;
}

static int32_t rtspExchange(void *context, int32_t step, const char *target) {
    static const char *labels[] = {
        "OPTIONS", "DESCRIBE", "SETUP streamid=audio", "SETUP streamid=video",
        "SETUP streamid=control", "ANNOUNCE", "PLAY", "PLAY streamid=video",
        "PLAY streamid=audio",
    };
    RTSP_MESSAGE response = {0};
    int error = -1;
    int result = 0;
    if (step < 0 || (size_t)step >= sizeof(labels) / sizeof(labels[0]))
        return -1;
    if (!rtspSendRequest(step, target, &response, &error)) {
        Limelog("RTSP %s request failed: %d\n", labels[step], error);
        return error == 0 ? -1 : error;
    }
    if (response.message.response.statusCode != 200) {
        result = response.message.response.statusCode;
        Limelog("RTSP %s%s failed: %d\n", labels[step], step < PL_RTSP_PLAY_ALL ? " request" : "", result);
        // Status zero is not a success, even when a legacy parser accepts it.
        if (result == 0)
            result = -1;
    } else {
        switch (step) {
        case PL_RTSP_DESCRIBE: result = rtspDescribeEffects(context, &response); break;
        case PL_RTSP_AUDIO:
        case PL_RTSP_VIDEO:
        case PL_RTSP_CONTROL: result = rtspSetupEffects(step, &response); break;
        }
    }
    freeMessage(&response);
    return result;
}

int performRtspHandshake(PSERVER_INFORMATION serverInfo) {
    static const PlRtspHandshakeOperations ops = {
        rtspPrepare, rtspOpenEnet, rtspExchange, rtspCleanup,
    };
    LC_ASSERT(RtspPortNumber != 0);
    LC_ASSERT(StreamConfig.streamingRemotely != STREAM_CFG_AUTO);
    const PlRtspHandshakeConfiguration config = {
        AppVersionQuad[0], AppVersionQuad[1], AppVersionQuad[2],
        StreamConfig.bitrate, CHANNEL_COUNT_FROM_AUDIO_CONFIGURATION(StreamConfig.audioConfiguration),
        (AudioCallbacks.capabilities & CAPABILITY_SLOW_OPUS_DECODER) != 0,
        StreamConfig.streamingRemotely == STREAM_CFG_REMOTE,
    };
    return pl_client_rtsp_handshake(serverInfo, &config, &ops);
}
