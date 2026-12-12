extern uint8_t *pl_client_rtsp_seal(const uint8_t *, size_t, uint32_t *,
                                   const uint8_t *, int32_t, int32_t *,
                                   void *(*)(size_t), void (*)(void *));
extern int32_t pl_client_rtsp_open(const uint8_t *, size_t, uint8_t *, int32_t);

static char *sealRtspMessage(PRTSP_MESSAGE request, int *messageLen) {
    int plaintextLen = 0;
    char *plain = serializeRtspMessage(request, &plaintextLen);
    if (plain == NULL)
        return NULL;
    if (!encryptedRtspEnabled) {
        *messageLen = plaintextLen;
        return plain;
    }
    uint8_t *record = pl_client_rtsp_seal(
        (const uint8_t *)StreamConfig.remoteInputAesKey, sizeof(StreamConfig.remoteInputAesKey),
        &encryptionSequenceNumber, (const uint8_t *)plain, plaintextLen, messageLen, malloc, free);
    free(plain);
    return (char *)record;
}

static bool unsealRtspMessage(char *wire, int len, PRTSP_MESSAGE response) {
    if (len <= 0)
        return false;
    if (encryptedRtspEnabled) {
        int offset = pl_client_rtsp_open(
            (const uint8_t *)StreamConfig.remoteInputAesKey, sizeof(StreamConfig.remoteInputAesKey),
            (uint8_t *)wire, len);
        switch (offset) {
        case -1: Limelog("RTSP encrypted header too small\n"); return false;
        case -2: Limelog("Rejecting unencrypted RTSP message\n"); return false;
        case -3: Limelog("Rejecting partial encrypted RTSP message\n"); return false;
        case -4: Limelog("Rejecting encrypted RTSP message with excess data\n"); return false;
        case -5: Limelog("Failed to decrypt RTSP response\n"); return false;
        }
        wire += offset;
        len -= offset;
    }
    if (parseRtspMessage(response, wire, len) != RTSP_ERROR_SUCCESS) {
        Limelog("Failed to parse RTSP response\n");
        return false;
    }
    return true;
}
