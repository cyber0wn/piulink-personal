typedef struct {
    const char *target, *host, *session;
    int32_t major, clientVersion;
} PlRtspRequestConfiguration;

typedef struct {
    char *(*generateSdp)(int32_t, int32_t *);
    void (*freeSdp)(void *);
    bool (*exchange)(PRTSP_MESSAGE, PRTSP_MESSAGE, bool, int32_t *);
} PlRtspRequestOperations;

extern bool pl_client_rtsp_request(int32_t, const PlRtspRequestConfiguration *, int32_t *,
                                  PRTSP_MESSAGE, const PlRtspRequestOperations *, int32_t *);

static bool rtspSendRequest(int32_t step, const char *target, PRTSP_MESSAGE response, int *error) {
    static const PlRtspRequestOperations ops = {
        getSdpPayloadForStreamConfig, free, transactRtspMessage,
    };
    const PlRtspRequestConfiguration config = {
        target != NULL ? target : rtspTargetUrl, useEnet ? NULL : urlAddr,
        hasSessionId ? sessionIdString : NULL, AppVersionQuad[0], rtspClientVersion,
    };
    return pl_client_rtsp_request(step, &config, &currentSeqNumber, response, &ops, error);
}
