#include "Limelight-internal.h"

typedef struct {
    int32_t version[4];
    int32_t clientVersion, width, height, fps, bitrate, packetSize, encryptionHeader;
    int32_t refreshRate, colorSpace, colorRange, channels, channelMask;
    uint16_t rtspPort, videoPort;
    uint32_t videoFormat, videoCapabilities, audioCapabilities;
    uint32_t encryptionSupported, encryptionRequested, encryptionEnabled, clientEncryption;
    bool ipv4, local, highQualitySurround, decoderInvalidation;
} PlSdpConfiguration;

typedef struct {
    int32_t packetSize;
    uint32_t encryptionEnabled;
    int32_t audioDuration;
    uint32_t warnings;
    bool audioEncryption, highQualitySurround;
} PlSdpEffects;

#ifndef PIULINK_SDP_OFFER
#define PIULINK_SDP_OFFER pl_client_sdp_offer
#endif
extern char *PIULINK_SDP_OFFER(const PlSdpConfiguration *, const char *, int32_t *,
                               PlSdpEffects *, void *(*)(size_t));

char *getSdpPayloadForStreamConfig(int rtspClientVersion, int *length) {
    LC_ASSERT(StreamConfig.streamingRemotely != STREAM_CFG_AUTO);
    LC_ASSERT(VideoPortNumber != 0);
    LC_ASSERT(!AudioEncryptionEnabled);
    char address[URLSAFESTRING_LEN];
    addrToUrlSafeString(&RemoteAddr, address, sizeof(address));
    const PlSdpConfiguration config = {
        {AppVersionQuad[0], AppVersionQuad[1], AppVersionQuad[2], AppVersionQuad[3]},
        rtspClientVersion, StreamConfig.width, StreamConfig.height, StreamConfig.fps, StreamConfig.bitrate,
        StreamConfig.packetSize, sizeof(ENC_VIDEO_HEADER), StreamConfig.clientRefreshRateX100,
        StreamConfig.colorSpace, StreamConfig.colorRange,
        CHANNEL_COUNT_FROM_AUDIO_CONFIGURATION(StreamConfig.audioConfiguration),
        CHANNEL_MASK_FROM_AUDIO_CONFIGURATION(StreamConfig.audioConfiguration),
        RtspPortNumber, VideoPortNumber, NegotiatedVideoFormat,
        VideoCallbacks.capabilities, AudioCallbacks.capabilities, EncryptionFeaturesSupported,
        EncryptionFeaturesRequested, EncryptionFeaturesEnabled, StreamConfig.encryptionFlags,
        RemoteAddr.ss_family == AF_INET, StreamConfig.streamingRemotely == STREAM_CFG_LOCAL,
        HighQualitySurroundSupported, AppVersionQuad[0] >= 7 && isReferenceFrameInvalidationSupportedByDecoder(),
    };
    PlSdpEffects effects;
    char *payload = PIULINK_SDP_OFFER(&config, address, length, &effects, malloc);
    if (payload == NULL)
        return NULL;
    StreamConfig.packetSize = effects.packetSize;
    EncryptionFeaturesEnabled = effects.encryptionEnabled;
    AudioPacketDuration = effects.audioDuration;
    AudioEncryptionEnabled = effects.audioEncryption;
    HighQualitySurroundEnabled = effects.highQualitySurround;
    if (effects.warnings & 1)
        Limelog("Enabling video encryption by host request despite client opt-out. Performance may suffer!");
    if (effects.warnings & 2)
        Limelog("Enabling audio encryption by host request despite client opt-out. Audio quality may suffer!");
    if (effects.warnings & 4)
        Limelog("Disabling split encode for HEVC on older GFE version");
    return payload;
}
