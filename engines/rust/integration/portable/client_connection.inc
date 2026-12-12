#include "piulink_client_connection.h"

#if STAGE_NONE != 0 || STAGE_PLATFORM_INIT != 1 || STAGE_NAME_RESOLUTION != 2 || \
    STAGE_AUDIO_STREAM_INIT != 3 || STAGE_RTSP_HANDSHAKE != 4 || STAGE_CONTROL_STREAM_INIT != 5 || \
    STAGE_VIDEO_STREAM_INIT != 6 || STAGE_INPUT_STREAM_INIT != 7 || STAGE_CONTROL_STREAM_START != 8 || \
    STAGE_VIDEO_STREAM_START != 9 || STAGE_AUDIO_STREAM_START != 10 || STAGE_INPUT_STREAM_START != 11
#error Unsupported Limelight connection stages
#endif

typedef struct {
    PSERVER_INFORMATION server;
    void* video;
    void* audio;
    int videoFlags;
    int audioFlags;
} NativeConnectionContext;

static void plConnectionSleep(uint32_t ms)
{
    PltSleepMs((int)ms);
}

static int32_t plResolveHost(void* opaque, uint16_t port)
{
    NativeConnectionContext* context = opaque;
    return resolveHostName(context->server->address, AF_UNSPEC, port, &RemoteAddr, &AddrLen);
}

static int32_t plStartNativeStage(void* opaque, int32_t step)
{
    NativeConnectionContext* context = opaque;
    switch (step) {
    case STAGE_PLATFORM_INIT: return initializePlatform();
    case STAGE_NAME_RESOLUTION:
        LC_ASSERT(RtspPortNumber != 0);
        return pl_client_connection_resolve(RtspPortNumber, plResolveHost, plConnectionSleep, context);
    case STAGE_AUDIO_STREAM_INIT: return initializeAudioStream();
    case STAGE_RTSP_HANDSHAKE: return performRtspHandshake(context->server);
    case STAGE_CONTROL_STREAM_INIT: return initializeControlStream();
    case STAGE_VIDEO_STREAM_INIT: initializeVideoStream(); return 0;
    case STAGE_INPUT_STREAM_INIT: initializeInputStream(); return 0;
    case STAGE_CONTROL_STREAM_START: return startControlStream();
    case STAGE_VIDEO_STREAM_START: return startVideoStream(context->video, context->videoFlags);
    case STAGE_AUDIO_STREAM_START: return startAudioStream(context->audio, context->audioFlags);
    case STAGE_INPUT_STREAM_START: return startInputStream();
    default: return -1;
    }
}

static void plStopNativeStage(int32_t step)
{
    switch (step) {
    case STAGE_INPUT_STREAM_START: Limelog("Stopping input stream..."); stopInputStream(); break;
    case STAGE_AUDIO_STREAM_START: Limelog("Stopping audio stream..."); stopAudioStream(); break;
    case STAGE_VIDEO_STREAM_START: Limelog("Stopping video stream..."); stopVideoStream(); break;
    case STAGE_CONTROL_STREAM_START: Limelog("Stopping control stream..."); stopControlStream(); break;
    case STAGE_INPUT_STREAM_INIT: Limelog("Cleaning up input stream..."); destroyInputStream(); break;
    case STAGE_VIDEO_STREAM_INIT: Limelog("Cleaning up video stream..."); destroyVideoStream(); break;
    case STAGE_CONTROL_STREAM_INIT: Limelog("Cleaning up control stream..."); destroyControlStream(); break;
    case STAGE_AUDIO_STREAM_INIT: Limelog("Cleaning up audio stream..."); destroyAudioStream(); break;
    case STAGE_PLATFORM_INIT: Limelog("Cleaning up platform..."); cleanupPlatform(); break;
    default: LC_ASSERT(false); return;
    }
    Limelog("done\n");
}

static void plStageStarting(int32_t step)
{
    static const char* const messages[STAGE_MAX] = {
        NULL, "Initializing platform...", "Resolving host name...", "Initializing audio stream...",
        "Starting RTSP handshake...", "Initializing control stream...", "Initializing video stream...",
        "Initializing input stream...", "Starting control stream...", "Starting video stream...",
        "Starting audio stream...", "Starting input stream..."
    };
    Limelog("%s", messages[step]);
    ListenerCallbacks.stageStarting(step);
}

static void plStageComplete(int32_t step)
{
    ListenerCallbacks.stageComplete(step);
    Limelog("done\n");
}

static void plStageFailed(int32_t step, int32_t error)
{
    switch (step) {
    case STAGE_VIDEO_STREAM_START: Limelog("Video stream start failed: %d\n", error); break;
    case STAGE_AUDIO_STREAM_START: Limelog("Audio stream start failed: %d\n", error); break;
    case STAGE_INPUT_STREAM_START: Limelog("Input stream start failed: %d\n", error); break;
    default: Limelog("failed: %d\n", error); break;
    }
    ListenerCallbacks.stageFailed(step, error);
}

static void plAddressReady(void)
{
    if (StreamConfig.streamingRemotely != STREAM_CFG_AUTO) {
        return;
    }
    bool nat64 = isNat64SynthesizedAddress(&RemoteAddr);
    int cap = pl_client_connection_packet_cap(nat64,
        !nat64 && isPrivateNetworkAddress(&RemoteAddr), RemoteAddr.ss_family == AF_INET);
    StreamConfig.streamingRemotely = cap == 0 ? STREAM_CFG_LOCAL : STREAM_CFG_REMOTE;
    if (cap != 0) {
        Limelog("Packet size capped at %d bytes for remote IPv%d streaming\n", cap, cap == 1024 ? 4 : 6);
        StreamConfig.packetSize = cap;
    }
}

static void plConnectionStarted(void)
{
    ListenerCallbacks.connectionStarted();
}

static const PiuLinkConnectionOps plConnectionOps = {
    plStartNativeStage, plStageStarting, plStageComplete, plStageFailed, plAddressReady,
    LiSendMouseMoveEvent, plConnectionSleep, plConnectionStarted,
};
