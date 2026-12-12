#include "receiver-client-engine.h"
#include "backend/nvhttp.h"

extern "C" {
#include "piulink_client_stream_bar.h"
#include "piulink_portable.h"
}

#include <algorithm>
#include <atomic>
#include <condition_variable>
#include <cstdlib>
#include <cstring>
#include <deque>
#include <memory>
#include <mutex>
#include <vector>
#include <SDL.h>

namespace {
constexpr size_t maxQueuedFrames = 6;
constexpr size_t maxFrameSize = 8 * 1024 * 1024;

struct Frame {
    DECODE_UNIT unit = {};
    std::vector<std::vector<char>> bytes;
    std::vector<LENTRY> entries;

    void add(const uint8_t* data, size_t length, int type)
    {
        bytes.emplace_back(data, data + length);
        entries.push_back({nullptr, nullptr, static_cast<int>(length), type});
        unit.fullLength += static_cast<int>(length);
    }

    void ready()
    {
        for (size_t i = 0; i < entries.size(); i++) {
            entries[i].data = bytes[i].data();
            entries[i].next = i + 1 < entries.size() ? &entries[i + 1] : nullptr;
        }
        unit.bufferList = entries.data();
    }
};

std::atomic<bool> usingRust{false};
std::mutex queueMutex;
std::condition_variable queued;
std::deque<std::unique_ptr<Frame>> frames;
std::unique_ptr<Frame> assembling;
bool interrupted = false;
bool waitingForKeyframe = true;
uint32_t firstFrameNumber = 0;
bool haveFirstFrame = false;
unsigned frameRate = 1;
uint8_t colorSpace = 0;

std::mutex callbackMutex;
uintptr_t generation = 0;
bool allowTermination = false;
CONNECTION_LISTENER_CALLBACKS connection;
DECODER_RENDERER_CALLBACKS video;
AUDIO_RENDERER_CALLBACKS audio;
PiulinkPcmInit initPcm;
PiulinkPcmPlay playPcm;

bool popFrame(VIDEO_FRAME_HANDLE* handle, PDECODE_UNIT* unit, bool wait)
{
    std::unique_lock<std::mutex> lock(queueMutex);
    if (wait) {
        queued.wait(lock, [] { return interrupted || !frames.empty(); });
    }
    if (interrupted || frames.empty()) {
        interrupted = false;
        return false;
    }
    auto frame = std::move(frames.front());
    frames.pop_front();
    *unit = &frame->unit;
    *handle = frame.release();
    return true;
}

int submit(void*, const uint8_t* bytes, size_t size, int32_t type, int32_t number,
           int32_t kind, uint16_t latency, int64_t received, int64_t enqueued)
{
    std::lock_guard<std::mutex> lock(queueMutex);
    if (!bytes || size == 0 || size > maxFrameSize ||
        (type != BUFFER_TYPE_PICDATA && type != BUFFER_TYPE_SPS && type != BUFFER_TYPE_PPS &&
         type != BUFFER_TYPE_VPS)) {
        return DR_NEED_IDR;
    }
    if (!assembling || assembling->unit.frameNumber != number) {
        assembling.reset(new Frame());
        auto& unit = assembling->unit;
        unit.frameNumber = number;
        unit.frameType = kind;
        unit.frameHostProcessingLatency = latency;
        unit.enqueueTimeMs = LiGetMillis();
        uint64_t elapsed = enqueued > received ? static_cast<uint64_t>(enqueued - received) : 0;
        unit.receiveTimeMs = unit.enqueueTimeMs - std::min(elapsed, unit.enqueueTimeMs);
        unit.colorspace = colorSpace;
    }
    if (assembling->entries.size() >= 8 ||
        size > maxFrameSize - static_cast<size_t>(assembling->unit.fullLength)) {
        assembling.reset();
        return DR_NEED_IDR;
    }
    assembling->add(bytes, size, type);
    if (type != BUFFER_TYPE_PICDATA) {
        return DR_OK;
    }
    if ((waitingForKeyframe && kind != FRAME_TYPE_IDR) || frames.size() >= maxQueuedFrames) {
        if (frames.size() >= maxQueuedFrames) {
            frames.clear();
        }
        assembling.reset();
        waitingForKeyframe = true;
        return DR_NEED_IDR;
    }
    if (!haveFirstFrame) {
        firstFrameNumber = static_cast<uint32_t>(number);
        haveFirstFrame = true;
    }
    waitingForKeyframe = false;
    uint32_t offset = static_cast<uint32_t>(number) - firstFrameNumber;
    assembling->unit.presentationTimeMs = static_cast<unsigned>(uint64_t(offset) * 1000 / frameRate);
    assembling->ready();
    frames.push_back(std::move(assembling));
    queued.notify_one();
    return DR_OK;
}

void resetQueue()
{
    std::lock_guard<std::mutex> lock(queueMutex);
    frames.clear();
    assembling.reset();
    interrupted = true;
    waitingForKeyframe = true;
    haveFirstFrame = false;
    queued.notify_all();
}

bool wantsSharedRust(PSTREAM_CONFIGURATION config, PDECODER_RENDERER_CALLBACKS decoder)
{
    const char* selected = std::getenv("PIULINK_MAC_RUST_CLIENT");
    return selected && std::strcmp(selected, "1") == 0 &&
        (config->supportedVideoFormats == VIDEO_FORMAT_H264 || config->supportedVideoFormats == VIDEO_FORMAT_H265) &&
        config->audioConfiguration == AUDIO_CONFIGURATION_STEREO &&
        (decoder->capabilities & CAPABILITY_PULL_RENDERER);
}
}

bool piulinkAuthenticateSharedRustHost(NvHTTP& http, const QString& appVersion,
                                      PSTREAM_CONFIGURATION config, PDECODER_RENDERER_CALLBACKS decoder)
{
    if (!wantsSharedRust(config, decoder) || appVersion != QStringLiteral("7.1.431.-1") ||
        http.serverCert().isNull()) return false;
    const QByteArray address = http.address().address().toLatin1();
    if (!pl_client_engine_direct_lan_route(address.constData(), http.httpPort(), http.httpsPort())) return false;

    try {
        const QString info = http.getServerInfo(NvHTTP::NVLL_ERROR, true);
        const QString protection = NvHTTP::getXmlString(info, "PiuLinkDeviceAccess");
        const int modes = NvHTTP::getXmlString(info, "ServerCodecModeSupport").toInt();
        const int required = config->supportedVideoFormats == VIDEO_FORMAT_H265 ? SCM_HEVC : SCM_H264;
        return http.authenticatedServerInfo() &&
            NvHTTP::getXmlString(info, "PairStatus") == QStringLiteral("1") &&
            NvHTTP::getXmlString(info, "appversion") == appVersion &&
            NvHTTP::getXmlString(info, "state").startsWith(QStringLiteral("SUNSHINE_")) &&
            (protection == QStringLiteral("0") || protection == QStringLiteral("1")) &&
            (modes & required) != 0;
    } catch (const GfeHttpResponseException&) {
        return false;
    } catch (const QtNetworkReplyException&) {
        return false;
    }
}

bool piulinkVerifiedSharedRustRoute(PSERVER_INFORMATION server, uint16_t httpPort, uint16_t httpsPort)
{
    return pl_client_engine_verified_lan_route(server->address, httpPort, httpsPort, server->rtspSessionUrl);
}

int piulinkStartConnection(PSERVER_INFORMATION server, PSTREAM_CONFIGURATION config,
                           PCONNECTION_LISTENER_CALLBACKS listener, PDECODER_RENDERER_CALLBACKS decoder,
                           PAUDIO_RENDERER_CALLBACKS audioRenderer, PiulinkPcmInit pcmInit, PiulinkPcmPlay pcmPlay,
                           bool verifiedRoute)
{
    if (!verifiedRoute || !wantsSharedRust(config, decoder)) {
        SDL_LogInfo(SDL_LOG_CATEGORY_APPLICATION, "PiuLink compatibility client selected");
        int compatResult = LiStartConnection(server, config, listener, decoder, audioRenderer, nullptr, 0, nullptr, 0);
        if (compatResult == 0) {
            piulinkMacStreamBarStart();
        }
        return compatResult;
    }
    resetQueue();
    {
        std::lock_guard<std::mutex> lock(queueMutex);
        interrupted = false;
        frameRate = static_cast<unsigned>(std::max(1, config->fps));
        colorSpace = static_cast<uint8_t>(config->colorSpace);
    }
    connection = *listener;
    video = *decoder;
    audio = *audioRenderer;
    initPcm = pcmInit;
    playPcm = pcmPlay;

    PlClientCallbacks callbacks = {};
    {
        std::lock_guard<std::mutex> lock(callbackMutex);
        callbacks.context = reinterpret_cast<void*>(++generation);
        allowTermination = true;
    }
    callbacks.stage_starting = [](void*, int32_t stage) { if (connection.stageStarting) connection.stageStarting(stage); };
    callbacks.stage_complete = [](void*, int32_t stage) { if (connection.stageComplete) connection.stageComplete(stage); };
    callbacks.stage_failed = [](void*, int32_t stage, int32_t err) { if (connection.stageFailed) connection.stageFailed(stage, err); };
    callbacks.connection_started = [](void*) {
        SDL_LogInfo(SDL_LOG_CATEGORY_APPLICATION, "PiuLink shared Rust client stream started");
        if (connection.connectionStarted) connection.connectionStarted();
    };
    callbacks.connection_terminated = [](void* context, int32_t error) {
        std::lock_guard<std::mutex> lock(callbackMutex);
        if (allowTermination && reinterpret_cast<uintptr_t>(context) == generation && connection.connectionTerminated) {
            connection.connectionTerminated(error);
        }
    };
    callbacks.connection_status_update = [](void*, int32_t status) {
        if (connection.connectionStatusUpdate) connection.connectionStatusUpdate(status);
    };
    callbacks.rumble = [](void*, uint16_t id, uint16_t low, uint16_t high) {
        if (connection.rumble) connection.rumble(id, low, high);
    };
    callbacks.rumble_triggers = [](void*, uint16_t id, uint16_t left, uint16_t right) {
        if (connection.rumbleTriggers) connection.rumbleTriggers(id, left, right);
    };
    callbacks.set_motion_event_state = [](void*, uint16_t id, uint8_t type, uint16_t rate) {
        if (connection.setMotionEventState) connection.setMotionEventState(id, type, rate);
    };
    callbacks.set_controller_led = [](void*, uint16_t id, uint8_t red, uint8_t green, uint8_t blue) {
        if (connection.setControllerLED) connection.setControllerLED(id, red, green, blue);
    };
    callbacks.set_hdr_mode = [](void*, bool enabled, const uint8_t*, size_t) {
        if (connection.setHdrMode) connection.setHdrMode(enabled);
    };
    callbacks.dr_setup = [](void*, int32_t format, int32_t width, int32_t height, int32_t fps) {
        return video.setup ? video.setup(format, width, height, fps, nullptr, 0) : 0;
    };
    callbacks.dr_start = [](void*) { if (video.start) video.start(); };
    callbacks.dr_stop = [](void*) { if (video.stop) video.stop(); };
    callbacks.dr_cleanup = [](void*) { if (video.cleanup) video.cleanup(); };
    callbacks.dr_submit_decode_unit = submit;
    callbacks.ar_init = [](void*, int32_t, int32_t rate, int32_t samples) { return initPcm(rate, samples); };
    callbacks.ar_start = [](void*) { if (audio.start) audio.start(); };
    callbacks.ar_stop = [](void*) { if (audio.stop) audio.stop(); };
    callbacks.ar_cleanup = [](void*) { if (audio.cleanup) audio.cleanup(); };
    callbacks.ar_play_sample = [](void*, const int16_t* data, size_t size) { playPcm(data, size); };

    PlClientStartConfig params = {};
    params.address = server->address;
    params.app_version = server->serverInfoAppVersion;
    params.rtsp_session_url = server->rtspSessionUrl;
    params.server_codec_modes = static_cast<uint32_t>(server->serverCodecModeSupport);
    params.width = config->width;
    params.height = config->height;
    params.fps = config->fps;
    params.bitrate_kbps = config->bitrate;
    params.packet_size = config->packetSize;
    params.streaming_remotely = config->streamingRemotely;
    params.audio_configuration = config->audioConfiguration;
    params.supported_video_formats = config->supportedVideoFormats;
    params.client_refresh_rate_x100 = config->clientRefreshRateX100;
    std::memcpy(params.ri_aes_key, config->remoteInputAesKey, sizeof(params.ri_aes_key));
    const auto* iv = reinterpret_cast<const uint8_t*>(config->remoteInputAesIv);
    params.ri_key_id = uint32_t(iv[0]) << 24 | uint32_t(iv[1]) << 16 | uint32_t(iv[2]) << 8 | uint32_t(iv[3]);
    // The shared receiver recovers with a fresh IDR. Advertise only slice count.
    params.video_capabilities = static_cast<int32_t>(static_cast<uint32_t>(decoder->capabilities) & 0xFF000000U);
    params.color_space = config->colorSpace;
    params.color_range = config->colorRange;

    usingRust = true;
    int result = pl_client_engine_register_callbacks(&callbacks) ? pl_client_engine_start(&params) : -1;
    if (result != 0) {
        piulinkStopConnection();
    } else {
        piulinkMacStreamBarStart();
    }
    return result;
}

void piulinkStopConnection()
{
    piulinkMacStreamBarStop();
    if (!usingRust) {
        LiStopConnection();
        return;
    }
    {
        std::lock_guard<std::mutex> lock(callbackMutex);
        allowTermination = false;
    }
    resetQueue();
    pl_client_engine_stop();
    resetQueue();
    usingRust = false;
}

bool piulinkWaitForNextVideoFrame(VIDEO_FRAME_HANDLE* handle, PDECODE_UNIT* unit)
{
    return usingRust ? popFrame(handle, unit, true) : LiWaitForNextVideoFrame(handle, unit);
}

bool piulinkPollNextVideoFrame(VIDEO_FRAME_HANDLE* handle, PDECODE_UNIT* unit)
{
    return usingRust ? popFrame(handle, unit, false) : LiPollNextVideoFrame(handle, unit);
}

void piulinkCompleteVideoFrame(VIDEO_FRAME_HANDLE handle, int status)
{
    if (!usingRust) {
        LiCompleteVideoFrame(handle, status);
        return;
    }
    delete static_cast<Frame*>(handle);
    if (status != DR_OK) {
        piulinkRequestIdrFrame();
    }
}

void piulinkWakeWaitForVideoFrame()
{
    if (!usingRust) {
        LiWakeWaitForVideoFrame();
        return;
    }
    std::lock_guard<std::mutex> lock(queueMutex);
    interrupted = true;
    queued.notify_all();
}

extern "C" int LiSendPiuLinkControl(int operation, int value);

void piulinkRequestIdrFrame()
{
    if (!usingRust) {
        LiRequestIdrFrame();
        return;
    }
    resetQueue();
    pl_client_engine_request_idr();
}

extern "C" int piulinkSendPiuLinkControl(int operation, int value)
{
    return usingRust
        ? pl_client_engine_send_piulink_control(operation, value)
        : LiSendPiuLinkControl(operation, value);
}

bool piulinkGetEstimatedRttInfo(uint32_t* rtt, uint32_t* variance)
{
    if (!usingRust) {
        return LiGetEstimatedRttInfo(rtt, variance);
    }
    int64_t packed = pl_client_engine_estimated_rtt();
    if (packed == -1) {
        return false;
    }
    if (rtt) *rtt = static_cast<uint32_t>(static_cast<uint64_t>(packed) >> 32);
    if (variance) *variance = static_cast<uint32_t>(packed);
    return true;
}

int piulinkSendMouseMoveEvent(short x, short y)
{
    if (!usingRust) return LiSendMouseMoveEvent(x, y);
    pl_client_engine_send_mouse_move(x, y);
    return 0;
}

int piulinkSendMousePositionEvent(short x, short y, short width, short height)
{
    if (!usingRust) return LiSendMousePositionEvent(x, y, width, height);
    pl_client_engine_send_mouse_position(x, y, width, height);
    return 0;
}

int piulinkSendMouseButtonEvent(char action, int button)
{
    if (!usingRust) return LiSendMouseButtonEvent(action, button);
    pl_client_engine_send_mouse_button(action, static_cast<uint8_t>(button));
    return 0;
}

int piulinkSendKeyboardEvent(short code, char action, char flags)
{
    if (!usingRust) return LiSendKeyboardEvent(code, action, flags);
    pl_client_engine_send_keyboard(code, action, flags, 0);
    return 0;
}

int piulinkSendUtf8TextEvent(const char* text, unsigned int length)
{
    if (!usingRust) return LiSendUtf8TextEvent(text, length);
    pl_client_engine_send_utf8(reinterpret_cast<const uint8_t*>(text), length);
    return 0;
}

int piulinkSendScrollEvent(signed char clicks)
{
    return usingRust ? piulinkSendHighResScrollEvent(short(clicks) * 120) : LiSendScrollEvent(clicks);
}

int piulinkSendHScrollEvent(signed char clicks)
{
    return usingRust ? piulinkSendHighResHScrollEvent(short(clicks) * 120) : LiSendHScrollEvent(clicks);
}

int piulinkSendHighResScrollEvent(short clicks)
{
    if (!usingRust) return LiSendHighResScrollEvent(clicks);
    pl_client_engine_send_scroll(clicks);
    return 0;
}

int piulinkSendHighResHScrollEvent(short clicks)
{
    if (!usingRust) return LiSendHighResHScrollEvent(clicks);
    pl_client_engine_send_hscroll(clicks);
    return 0;
}

int piulinkSendMultiControllerEvent(short slot, short mask, int buttons, unsigned char lt, unsigned char rt,
                                  short lx, short ly, short rx, short ry)
{
    if (!usingRust) return LiSendMultiControllerEvent(slot, mask, buttons, lt, rt, lx, ly, rx, ry);
    pl_client_engine_send_multi_controller(slot, mask, buttons, lt, rt, lx, ly, rx, ry);
    return 0;
}

uint32_t piulinkGetHostFeatureFlags()
{
    return usingRust ? pl_client_engine_host_feature_flags() : LiGetHostFeatureFlags();
}

int piulinkSendTouchEvent(uint8_t event, uint32_t pointer, float x, float y, float pressure,
                         float major, float minor, uint16_t rotation)
{
    return usingRust
        ? pl_client_engine_send_touch(event, pointer, x, y, pressure, major, minor, rotation)
        : LiSendTouchEvent(event, pointer, x, y, pressure, major, minor, rotation);
}

int piulinkSendPenEvent(uint8_t event, uint8_t tool, uint8_t buttons, float x, float y,
                       float pressure, float major, float minor, uint16_t rotation, uint8_t tilt)
{
    return usingRust
        ? pl_client_engine_send_pen(event, tool, buttons, x, y, pressure, major, minor, rotation, tilt)
        : LiSendPenEvent(event, tool, buttons, x, y, pressure, major, minor, rotation, tilt);
}

int piulinkSendControllerArrivalEvent(uint8_t slot, uint16_t mask, uint8_t type, uint32_t buttons,
                                     uint16_t capabilities)
{
    return usingRust
        ? pl_client_engine_send_controller_arrival(slot, mask, type, buttons, capabilities)
        : LiSendControllerArrivalEvent(slot, mask, type, buttons, capabilities);
}

int piulinkSendControllerBatteryEvent(uint8_t slot, uint8_t state, uint8_t percentage)
{
    return usingRust
        ? pl_client_engine_send_controller_battery(slot, state, percentage)
        : LiSendControllerBatteryEvent(slot, state, percentage);
}

int piulinkSendControllerMotionEvent(uint8_t slot, uint8_t type, float x, float y, float z)
{
    return usingRust
        ? pl_client_engine_send_controller_motion(slot, type, x, y, z)
        : LiSendControllerMotionEvent(slot, type, x, y, z);
}

int piulinkSendControllerTouchEvent(uint8_t slot, uint8_t event, uint32_t pointer, float x, float y,
                                   float pressure)
{
    return usingRust
        ? pl_client_engine_send_controller_touch(slot, event, pointer, x, y, pressure)
        : LiSendControllerTouchEvent(slot, event, pointer, x, y, pressure);
}
