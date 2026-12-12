#include "piulink_audio_decode.h"

typedef char PlAudioPacketLayoutCheck[
    MAX_PACKET_SIZE == 1400 && sizeof(RTP_PACKET) == 12 &&
    offsetof(RTP_PACKET, sequenceNumber) == 2 ? 1 : -1];

static void deliverAudioSample(void *context, const uint8_t *data, size_t length,
                               bool plc, bool encrypted) {
    (void)context;
    (void)encrypted;
    if (plc) {
        AudioCallbacks.decodeAndPlaySample(NULL, 0);
        return;
    }
#ifdef LC_DEBUG
    if (opusHeaderByte == INVALID_OPUS_HEADER) {
        opusHeaderByte = data[0];
        LC_ASSERT_VT(opusHeaderByte != INVALID_OPUS_HEADER);
    }
    else {
        // Sunshine may vary the header for surround sound.
        LC_ASSERT_VT(data[0] == opusHeaderByte || IS_SUNSHINE());
    }
#endif
    AudioCallbacks.decodeAndPlaySample((char *)data, (int)length);
}

static void reportAudioGap(void *context, uint16_t expected, uint16_t received) {
    (void)context;
    Limelog("Network dropped audio data (expected %d, but received %d)\n",
            expected == 0 ? 65536 : expected, received);
}

static void reportAudioDecryptFailure(void *context, uint16_t sequence) {
    (void)context;
    Limelog("Failed to decrypt audio packet (sequence number: %u)\n", (unsigned int)sequence);
    LC_ASSERT_VT(false);
}

static void decodeInputData(PQUEUED_AUDIO_PACKET packet) {
    static const PlAudioDecodeOps ops = {
        deliverAudioSample, reportAudioGap, reportAudioDecryptFailure,
    };
    // A zero-length entry is the RTP queue's packet loss placeholder. A
    // negative size becomes out of range when converted and is also rejected.
    int status = pl_audio_decode_input(&lastSeq, (const uint8_t *)packet->data,
        (size_t)packet->header.size, AudioEncryptionEnabled,
        (const uint8_t *)StreamConfig.remoteInputAesKey, sizeof(StreamConfig.remoteInputAesKey),
        avRiKeyId, NULL, &ops);
    if (status == -1)
        Limelog("Discarding malformed audio packet (length: %d)\n", packet->header.size);
}
