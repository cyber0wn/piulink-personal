"""Bind pinned PiuLink client sources to the portable Rust stream core."""
import argparse
from pathlib import Path
import shutil
import sys

from nal_adapter import convert_payload
from client_control_route_adapter import windows_control_route
from windows_audio_sync_adapter import audio_sync
from windows_video_receive_adapter import control_video_loss, video_loss_complete, video_receive
from windows_video_reconstruct_adapter import video_reconstruct
from windows_video_transition_adapter import video_transition
from windows_video_recovery_adapter import video_recovery
from windows_video_header_state_adapter import video_header_state
from windows_video_packet_sequence_adapter import video_packet_sequence
from windows_video_final_gate_adapter import video_final_gate


def once(text, old, new):
    if text.count(old) != 1:
        raise ValueError(f"Unsupported client source: {old[:65]}")
    return text.replace(old, new)


def readiness(text):
    text = once(text, "if (queue->pendingFecBlockList.count < neededPackets) {", """uint8_t readiness = pl_block_readiness(totalPackets, neededPackets,
        queue->pendingFecBlockList.count, queue->missingPackets, queue->reportedLostFrame, queue->receivedOosData);
    if (readiness != 1) {""")
    return once(text, "if (queue->missingPackets > totalPackets - neededPackets) {", "if (readiness == 2) {")


def frame_header(text):
    return once(text, "typedef struct _RTP_VIDEO_QUEUE {", """typedef struct {
    RTPV_QUEUE_LIST blocks[4];
    uint32_t number;
    uint8_t count, last;
} PlFrame;
typedef void (*PlConsume)(PRTPV_QUEUE_LIST, bool);
void pl_frame_discard(PlFrame *, PlConsume);
int32_t pl_frame_stage(PlFrame *, uint32_t, uint8_t, uint8_t, PRTPV_QUEUE_LIST, uint32_t, PlConsume);

typedef struct _RTP_VIDEO_QUEUE {
    PlFrame rustFrame;""")


def stage_frame(text):
    text = once(text, "void RtpvCleanupQueue", "static void consumeBlock(PRTPV_QUEUE_LIST, bool);\n\nvoid RtpvCleanupQueue")
    discard = "purgeListEntries(&queue->completedFecBlockList);"
    if text.count(discard) != 4:
        raise ValueError("Unknown frame discard paths")
    text = text.replace(discard, "pl_frame_discard(&queue->rustFrame, consumeBlock);")
    text = once(text, "static void submitCompletedFrame(PRTP_VIDEO_QUEUE queue) {",
                """static void consumeBlock(PRTPV_QUEUE_LIST list, bool deliver) {
    if (!deliver) {
        purgeListEntries(list);
        return;
    }""")
    begin = text.index("static void consumeBlock(PRTPV_QUEUE_LIST list")
    end = text.index("\n}", begin)
    body = text[begin:end].replace("queue->completedFecBlockList.", "list->").replace("&queue->completedFecBlockList", "list")
    text = text[:begin] + body + text[end:]
    text = once(text, "if (queue->multiFecCurrentBlockNumber < queue->multiFecLastBlockNumber) {\n                // Move on",
                """int action = pl_frame_stage(&queue->rustFrame, queue->currentFrameNumber,
                    queue->multiFecCurrentBlockNumber, queue->multiFecLastBlockNumber,
                    &queue->completedFecBlockList, queue->bufferDataPackets, consumeBlock);
            if (action == 0) {
                // Move on""")
    return once(text, "submitCompletedFrame(queue);",
                """if (action < 0 && !queue->reportedLostFrame) {
                    notifyFrameLost(queue->currentFrameNumber, false);
                }""")


def video(text, readiness_policy=True):
    text = once(text, "    reed_solomon_init();", "")
    text = once(text, "    reed_solomon* rs = NULL;", "")
    start = text.index("    rs = reed_solomon_new(")
    end = text.index("    memset(marks,", start)
    text = text[:start] + text[end:]
    text = once(text, "    reed_solomon_release(rs);", "")
    for name in ("reed_solomon_decode", "reed_solomon_reconstruct"):
        call = f"{name}(rs, packets, marks, totalPackets, receiveSize)"
        if call in text:
            text = once(text, call, "(pl_video_recover(packets, marks, queue->bufferDataPackets, queue->bufferParityPackets, receiveSize) < 0 ? -1 : 0)")
            break
    else:
        raise ValueError("Unknown video recovery call")
    if readiness_policy:
        text = readiness(text)
    return '#include "piulink_portable.h"\n' + stage_frame(text)


def audio(text):
    start = text.index("    reed_solomon_init();")
    end_marker = "    memcpy(queue->rs->p, parity, sizeof(parity));"
    if end_marker not in text:
        end_marker = "    memcpy(queue->rs->parity, parity, sizeof(parity));"
    end = text.index(end_marker, start) + len(end_marker)
    if "0x77, 0x40, 0x38, 0x0e, 0xc7, 0xa7, 0x0d, 0x6c" not in text[start:end]:
        raise ValueError("Unsupported audio parity coefficients")
    text = text[:start] + text[end:]
    text = once(text, "    reed_solomon_release(queue->rs);", "")
    for name in ("reed_solomon_decode", "reed_solomon_reconstruct"):
        call = f"{name}(queue->rs, shards, block->marks, RTPA_TOTAL_SHARDS, block->blockSize)"
        if call in text:
            text = once(text, call, "(pl_audio_recover(shards, block->marks, block->blockSize) < 0 ? -1 : 0)")
            return '#include "piulink_portable.h"\n' + text
    raise ValueError("Unknown audio recovery call")


def audio_queue_header(text):
    start = text.index("typedef struct _RTPA_FEC_BLOCK {")
    end_marker = "} RTP_AUDIO_QUEUE, *PRTP_AUDIO_QUEUE;"
    end = text.index(end_marker, start) + len(end_marker)
    return (text[:start] + "typedef struct _RTP_AUDIO_QUEUE {\n"
            "    void* rust;\n" + end_marker + text[end:])


def parser(text):
    start = text.index("// Check if String s begins")
    end = text.index("// Create new RTSP message struct", start)
    text = text[:start] + """#include "piulink_rtsp.h"
int parseRtspMessage(PRTSP_MESSAGE msg, char *data, int len) {
    return pl_rtsp_parse(msg, data, len, malloc, free);
}
""" + text[end:]
    start = text.index("bool appendString(")
    end = text.index("// Free everything", start)
    return text[:start] + """char *serializeRtspMessage(PRTSP_MESSAGE msg, int *len) {
    return pl_rtsp_serialize(msg, len, malloc);
}
""" + text[end:]


def video_payload(text, platform):
    text = convert_payload(text, harmony=platform == "harmony")
    text = once(text, "        // Parse the frame type from the header", """        PlFrameHeader header;
        uint8_t fields = pl_inspect_header((const uint8_t*)currentPos.data + currentPos.offset,
                                          currentPos.length, AppVersionQuad, &header);""")
    text = once(text, "APP_VERSION_AT_LEAST(7, 1, 350) && currentPos.length >= 4",
                "fields & PL_HEADER_KIND")
    text = text.replace("currentPos.data[currentPos.offset + 3]", "header.kind")
    start = text.index("        // Sunshine can provide host processing latency")
    end = text.index("        // We only parse H.264 and HEVC", start)
    text = text[:start] + """        if (fields & PL_HEADER_LATENCY)
            frameHostProcessingLatency = header.latency;
        if ((fields & PL_HEADER_TAIL) && !(NegotiatedVideoFormat & (VIDEO_FORMAT_MASK_H264 | VIDEO_FORMAT_MASK_H265)))
            lastPacketPayloadLength = header.tail;
        frameHeaderSize = header.size;
        LC_ASSERT_VT(fields & PL_HEADER_COMPLETE);
        if (fields & PL_HEADER_COMPLETE) {
            currentPos.offset += frameHeaderSize;
            currentPos.length -= frameHeaderSize;
        }

""" + text[end:]
    return '#include "piulink_frame_header.h"\n' + text


def connection(text):
    text = once(text, "// Stop the connection by undoing", '#include "piulink_connection.inc"\n\n// Stop the connection by undoing')
    start = text.index("    if (stage == STAGE_INPUT_STREAM_START)")
    end = text.index("    LC_ASSERT(stage == STAGE_NONE);", start)
    text = text[:start] + "    pl_client_connection_unwind(&stage, plStopNativeStage);\n    pl_client_termination_drain();\n" + text[end:]
    start = text.index('    Limelog("Initializing platform...");')
    end = text.index("\nCleanup:", start)
    # An earlier validation can jump directly to Cleanup, so keep this a C struct.
    text = text[:start] + """    NativeConnectionContext context = { serverInfo, renderContext, audioContext, drFlags, arFlags };
    err = pl_client_connection_start(&stage, &plConnectionOps, &context);
""" + text[end:]
    start = text.index("static ConnListenerConnectionTerminated originalTerminationCallback;")
    end = text.index("// Common globals", start)
    text = text[:start] + "\n" + text[end:]
    text = once(text, "volatile bool ConnectionInterrupted;\n", "")
    text = once(text, "    ConnectionInterrupted = true;", "    pl_client_termination_interrupt();")
    text = once(text, "    // Disable termination callbacks now\n    alreadyTerminated = true;\n\n", "")
    text = once(text, "    originalTerminationCallback = clCallbacks->connectionTerminated;\n", "")
    text = once(text, "    alreadyTerminated = false;\n    ConnectionInterrupted = false;",
                "    pl_client_termination_arm(clCallbacks->connectionTerminated);")
    start = text.index("static void terminationCallbackThreadFunc(")
    end = text.index("static bool parseRtspPortNumberFromUrl", start)
    return text[:start] + """static void ClInternalConnectionTerminated(int errorCode)
{
    if (!pl_client_termination_signal(errorCode)) {
        Limelog("Failed to create asynchronous termination thread\\n");
    }
}

""" + text[end:]


def control_interrupt(text):
    marker = "ConnectionInterrupted = true;"
    if text.count(marker) != 6:
        raise ValueError("Unsupported Windows control-stream interruption paths")
    return text.replace(marker, "LiInterruptConnection();")


def control_frame_feedback(text):
    start = text.index("static void lossStatsThreadFunc(")
    end = text.index("static void invalidateRefFramesFunc(", start)
    return text[:start] + '#include "client_frame_feedback.inc"\n\n' + text[end:]


def control_cipher(text):
    text = once(text, "static uint32_t currentEnetSequenceNumber;", "static uint64_t currentEnetSequenceNumber;")
    for context in ("encryptionCtx", "decryptionCtx"):
        text = once(text, f"static PPLT_CRYPTO_CONTEXT {context};\n", "")
        text = once(text, f"    {context} = PltCreateCryptoContext();\n", "")
        text = once(text, f"    PltDestroyCryptoContext({context});\n", "")
    start = text.index("typedef struct _NVCTL_ENET_PACKET_HEADER_V2")
    end = text.index("typedef struct _QUEUED_FRAME_INVALIDATION_TUPLE", start)
    text = text[:start] + text[end:]
    start = text.index("static bool encryptControlMessage(")
    end = text.index("static void enetPacketFreeCb(", start)
    text = text[:start] + text[end:]
    start = text.index("    if (encryptedControlStream) {", text.index("static bool sendMessageEnet("))
    end = text.index("        // enetMutex still locked here", start)
    text = text[:start] + """    if (paylen < 0 || (paylen && !payload)) {
        return false;
    }
    if (encryptedControlStream) {
        enetPacket = enet_packet_create(NULL, PL_CONTROL_HEADER + (size_t)paylen, flags);
        if (enetPacket == NULL) {
            return false;
        }
        if (paylen) {
            memcpy(enetPacket->data + PL_CONTROL_HEADER, payload, paylen);
        }
        PltLockMutex(&enetMutex);
        if (!pl_client_control_seal((const uint8_t*)StreamConfig.remoteInputAesKey,
                                    (EncryptionFeaturesEnabled & SS_ENC_CONTROL_V2) != 0,
                                    &currentEnetSequenceNumber, (uint16_t)ptype,
                                    enetPacket->data, enetPacket->dataLength)) {
            Limelog("Failed to encrypt control stream message\\n");
            enet_packet_destroy(enetPacket);
            PltUnlockMutex(&enetMutex);
            return false;
        }

""" + text[end:]
    start = text.index("                    PNVCTL_ENCRYPTED_PACKET_HEADER encHdr;")
    end = text.index("                    // We need to byteswap", start)
    return '#include "piulink_client_control_cipher.h"\n' + text[:start] + """                    size_t opened = pl_client_control_open((const uint8_t*)StreamConfig.remoteInputAesKey,
                        (EncryptionFeaturesEnabled & SS_ENC_CONTROL_V2) != 0,
                        event.packet->data, event.packet->dataLength);
                    if (opened == 0 || (ctlHdr = malloc(opened)) == NULL) {
                        Limelog("Failed to decrypt control packet of size %d\\n", (int)event.packet->dataLength);
                        enet_packet_destroy(event.packet);
                        continue;
                    }
                    memcpy(ctlHdr, event.packet->data + PL_CONTROL_V1_OFFSET, opened);
                    packetLength = (int)opened;

""" + text[end:]


def opus_sdp(text):
    start = text.index("static int parseOpusConfigFromParamString(")
    end = text.index("// Parse the server port from the Transport header", start)
    text = text[:start] + text[end:]
    start = text.index("// Parses the Opus configuration from an RTSP DESCRIBE response")
    end = text.index("static bool parseUrlAddrFromRtspUrlString", start)
    return text[:start] + """int32_t pl_client_opus_sdp(const char*, int32_t, POPUS_MULTISTREAM_CONFIGURATION,
                             POPUS_MULTISTREAM_CONFIGURATION, bool*);
typedef char PlClientOpusConfigSizeCheck[sizeof(OPUS_MULTISTREAM_CONFIGURATION) == 28 &&
                                        AUDIO_CONFIGURATION_MAX_CHANNEL_COUNT == 8 ? 1 : -1];

static int parseOpusConfigurations(PRTSP_MESSAGE response) {
    int channels = CHANNEL_COUNT_FROM_AUDIO_CONFIGURATION(StreamConfig.audioConfiguration);
    int result = pl_client_opus_sdp(response->payload, channels, &NormalQualityOpusConfig,
                                    &HighQualityOpusConfig, &HighQualitySurroundSupported);
    if (result != 0)
        Limelog("Invalid RTSP Opus configuration for %d channels: %d\\n", channels, result);
    return result;
}

""" + text[end:]


def rtsp_tcp(text):
    text = once(text, "static SOCKET sock = INVALID_SOCKET;\n", "")
    start = text.index("// Send RTSP message and get response over TCP")
    end = text.index("static bool transactRtspMessage(", start)
    return text[:start] + '#include "piulink_rtsp_tcp.inc"\n\n' + text[end:]


def rtsp_record(text):
    start = text.index("#define ENCRYPTED_RTSP_BIT")
    end = text.index("// Send RTSP message and get response over ENet", start)
    text = text[:start] + '#include "piulink_rtsp_record.inc"\n\n' + text[end:]
    for line in ("static PPLT_CRYPTO_CONTEXT encryptionCtx;", "static PPLT_CRYPTO_CONTEXT decryptionCtx;",
                 "    encryptionCtx = PltCreateCryptoContext();", "    decryptionCtx = PltCreateCryptoContext();",
                 "    PltDestroyCryptoContext(encryptionCtx);", "    PltDestroyCryptoContext(decryptionCtx);",
                 "    decryptionCtx = encryptionCtx = NULL;"):
        text = once(text, line + "\n", "")
    return text


def rtsp_handshake(text):
    text = once(text, "static char* controlStreamId;\n", "")
    begin = text.index("// Perform RTSP Handshake")
    native = text[begin:]

    def take(start, end):
        first = native.index(start)
        return native[first:native.index(end, first)]

    target = take("        // If we have an RTSP URL", "    switch (AppVersionQuad[0])")
    enet = take("        ENetAddress address;", "enet_host_flush(client);") + "enet_host_flush(client);\n"
    cleanup = take("    // Cleanup the ENet stuff", "    return ret;")
    return text[:begin] + """static void rtspPrepare(void *context, bool enet, int32_t version, bool preferSessionUrl) {
    PSERVER_INFORMATION serverInfo = context;
    useEnet = enet;
    currentSeqNumber = 1;
    hasSessionId = false;
    rtspClientVersion = version;
    AudioEncryptionEnabled = false;
    encryptedRtspEnabled = serverInfo->rtspSessionUrl && strstr(serverInfo->rtspSessionUrl, "rtspenc://");
    if (preferSessionUrl) {
""" + target + """}

static int32_t rtspOpenEnet(void) {
""" + enet + """    return 0;
}

static void rtspCleanup(void) {
""" + cleanup + """}

#include "piulink_rtsp_handshake.inc"
"""


def windows_rtsp(text):
    text = rtsp_record(rtsp_tcp(opus_sdp(text)))
    start = text.index("// Send RTSP message and get response over ENet")
    end = text.index('#include "piulink_rtsp_tcp.inc"', start)
    text = text[:start] + '#include "piulink_rtsp_enet.inc"\n\n' + text[end:]
    start = text.index("// Create RTSP Option")
    end = text.index('#include "piulink_rtsp_record.inc"', start)
    text = text[:start] + text[end:]
    start = text.index("// Send RTSP OPTIONS request")
    end = text.index("int32_t pl_client_opus_sdp(", start)
    text = text[:start] + '#include "piulink_rtsp_request.inc"\n\n' + text[end:]
    start = text.index("// SDP attributes are in the form")
    end = text.index("// Perform RTSP Handshake", start)
    text = text[:start] + text[end:]
    return rtsp_handshake(text)


def windows_audio_decode(text):
    for line in (
        "static PPLT_CRYPTO_CONTEXT audioDecryptionCtx;",
        "    audioDecryptionCtx = PltCreateCryptoContext();",
        "    PltDestroyCryptoContext(audioDecryptionCtx);",
    ):
        text = once(text, line + "\n", "")
    start = text.index("static void decodeInputData(")
    end = text.index("static void AudioReceiveThreadProc(", start)
    return text[:start] + '#include "piulink_audio_decode.inc"\n\n' + text[end:]


def windows_input_worker(text):
    start = text.index("static void inputSendThreadProc(")
    end = text.index("// This function tells GFE that we support haptics", start)
    return text[:start] + '#include "piulink_client_input_worker.inc"\n\n' + text[end:]


def integrate(src, platform):
    here = Path(__file__).resolve().parent
    replacements = {"RtpVideoQueue.h": frame_header, "RtpVideoQueue.c": video, "RtpAudioQueue.c": audio, "ByteBuffer.c": lambda _: '#include "ByteBuffer.h"\n'}
    replacements["VideoDepacketizer.c"] = lambda text: video_payload(text, platform)
    # This fork marks duplicate RTSP fields and compares names case-insensitively.
    if platform != "harmony":
        replacements["RtspParser.c"] = parser
    if platform == "ios":
        replacements["RtspConnection.c"] = opus_sdp
    if platform in ("macos", "linux"):
        def unix_control_extension(text):
            if "LiSendPiuLinkControl(" in text:
                return text
            return text + """
int LiSendPiuLinkControl(int operation, int value) {
    if (operation < 0 || operation > 4 || !encryptedControlStream || !IS_SUNSHINE()) {
        return -1;
    }
    uint32_t payload[2] = { LE32((uint32_t)operation), LE32((uint32_t)value) };
    return sendMessageAndForget(0x55A0, sizeof(payload), payload, 0, ENET_PACKET_FLAG_RELIABLE, false) ? 0 : -1;
}
"""
        replacements["ControlStream.c"] = unix_control_extension
    if platform == "windows":
        wire = here.parent / "wire"
        sys.path.insert(0, str(wire))
        sys.path.insert(0, str(here.parent / "android"))
        from async_feedback import async_callbacks, hdr_feedback
        from block import block_header, block_queue
        from control_poll import control_poll
        from input_adapter import client_inputs, client_keyboard
        from pointer_adapter import client as client_pointer
        from video_reassembly import adapt as video_reassembly

        replacements["RtpVideoQueue.h"] = lambda text: frame_header(block_header(text))
        replacements["RtpVideoQueue.c"] = lambda text: video_loss_complete(
            video(block_queue(video_transition(video_reconstruct(text))), readiness_policy=False))
        replacements["VideoStream.c"] = video_receive
        replacements["VideoDepacketizer.c"] = lambda text: video_reassembly(video_final_gate(video_packet_sequence(
            video_header_state(video_recovery(video_payload(text, platform))))),
            guard_after_anchor='#include "Limelight-internal.h"')
        shutil.copy2(wire / "block.h", src / "piulink_block.h")
        audio_bridge = (here.parent / "android" / "audio_queue.c").read_text()
        replacements["RtpAudioQueue.c"] = lambda _: audio_bridge
        replacements["RtpAudioQueue.h"] = audio_queue_header
        replacements["InputStream.c"] = lambda text: windows_input_worker(
            client_inputs(client_pointer(client_keyboard(text), native_worker=False), native_worker=False)
        )
        shutil.copy2(wire / "fec.h", src / "piulink_fec.h")
        replacements["Connection.c"] = connection
        replacements["RtspConnection.c"] = windows_rtsp
        replacements["SdpGenerator.c"] = lambda _: '#include "piulink_sdp_offer.inc"\n'
        replacements["ControlStream.c"] = lambda text: windows_control_route(
            '#include "piulink_android_control_poll.h"\n#include "piulink_android_feedback.h"\n'
            + control_frame_feedback(
                hdr_feedback(async_callbacks(control_poll(control_cipher(control_interrupt(control_video_loss(text))))))
            )
        )
        replacements["AudioStream.c"] = lambda text: audio_sync(windows_audio_decode(text))
        replacements["Limelight-internal.h"] = lambda text: once(
            text, "extern volatile bool ConnectionInterrupted;",
            '#include "piulink_client_termination.h"\n#define ConnectionInterrupted (pl_client_termination_interrupted())',
        )
        shutil.copy2(here / "client_connection.inc", src / "piulink_connection.inc")
        shutil.copy2(here / "client_audio_decode.inc", src / "piulink_audio_decode.inc")
        shutil.copy2(wire / "android_audio_decode.h", src / "piulink_audio_decode.h")
        shutil.copy2(here / "client_input_worker.inc", src / "piulink_client_input_worker.inc")
        shutil.copy2(here / "piulink_client_audio_sync.h", src)
        shutil.copy2(here / "piulink_video_receive.h", src)
        shutil.copy2(here / "piulink_client_video_loss.h", src)
        shutil.copy2(here / "piulink_client_video_reconstruct.h", src)
        shutil.copy2(here / "piulink_client_video_transition.h", src)
        shutil.copy2(wire / "android_video_recovery.h", src / "piulink_android_video_recovery.h")
        shutil.copy2(wire / "android_video_header_state.h", src / "piulink_android_video_header_state.h")
        shutil.copy2(wire / "android_video_packet_sequence.h", src / "piulink_android_video_packet_sequence.h")
        shutil.copy2(wire / "android_video_final_gate.h", src / "piulink_android_video_final_gate.h")
        shutil.copy2(wire / "android_video_reassembly.h", src / "piulink_android_video_reassembly.h")
        shutil.copy2(here / "piulink_client_connection.h", src)
        shutil.copy2(here / "piulink_client_termination.h", src)
        shutil.copy2(here / "piulink_client_control_cipher.h", src)
        shutil.copy2(wire / "android_control_poll.h", src / "piulink_android_control_poll.h")
        shutil.copy2(wire / "android_feedback.h", src / "piulink_android_feedback.h")
        shutil.copy2(wire / "client_control_route.h", src / "piulink_client_control_route.h")
        shutil.copy2(here / "client_frame_feedback.inc", src)
        shutil.copy2(here / "client_rtsp_tcp.inc", src / "piulink_rtsp_tcp.inc")
        shutil.copy2(here / "client_rtsp_record.inc", src / "piulink_rtsp_record.inc")
        shutil.copy2(here / "client_rtsp_handshake.inc", src / "piulink_rtsp_handshake.inc")
        shutil.copy2(here / "client_rtsp_enet.inc", src / "piulink_rtsp_enet.inc")
        shutil.copy2(here / "client_rtsp_request.inc", src / "piulink_rtsp_request.inc")
        shutil.copy2(here / "client_sdp_offer.inc", src / "piulink_sdp_offer.inc")
    updates = []
    for name, transform in replacements.items():
        path = src / name
        original = path.read_text()
        converted = transform(original)
        if platform == "ios":
            # tvOS shares the Xcode static-library target with iOS.
            fallback = path.with_name(path.name + ".tvos.inc")
            updates.append((fallback, original))
            converted = (f'#include <TargetConditionals.h>\n#if TARGET_OS_TV\n#include "{fallback.name}"\n#else\n'
                         + converted + "\n#endif\n")
        updates.append((path, converted))
    for path, value in updates:
        path.write_text(value)
    shutil.copy2(here / "piulink_portable.h", src)
    shutil.copy2(here / "piulink_frame_header.h", src)
    if platform != "harmony":
        shutil.copy2(here.parent / "wire/rtsp_adapter.h", src / "piulink_rtsp.h")


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("platform", choices=["ios", "macos", "harmony", "windows", "linux"])
    p.add_argument("native", type=Path)
    args = p.parse_args()
    integrate(args.native, args.platform)
