"""Port the Windows AudioStream startup/resynchronization policy to Rust."""


def once(text, old, new):
    if text.count(old) != 1:
        raise ValueError(f"Unsupported AudioStream source anchor: {old[:70]!r}")
    return text.replace(old, new)


def audio_sync(text):
    text = once(text, "#include \"Limelight-internal.h\"", "#include \"Limelight-internal.h\"\n#include \"piulink_client_audio_sync.h\"")
    text = once(text, "    uint32_t packetsToDrop;\n    int waitingForAudioMs;", "    AudioStartupSync* audioSync;")
    text = once(text, "    packet = NULL;\n    packetsToDrop = 500 / AudioPacketDuration;", "    packet = NULL;\n    audioSync = pl_client_audio_sync_new(AudioPacketDuration, firstReceiveTime);")
    text = once(text, "    waitingForAudioMs = 0;\n", "")
    text = once(text, """            if (!receivedDataFromPeer) {
                waitingForAudioMs += UDP_RECV_POLL_TIMEOUT_MS;
            }
            else {
                // If we hit this path, there are no queued audio packets on the host PC,
                // so we don't need to drop anything.
                packetsToDrop = 0;
            }""", "            pl_client_audio_sync_timeout(audioSync, UDP_RECV_POLL_TIMEOUT_MS);")
    text = once(text, """        if (!receivedDataFromPeer) {
            receivedDataFromPeer = true;
            Limelog("Received first audio packet after %d ms\\n", waitingForAudioMs);

            if (firstReceiveTime != 0) {
                packetsToDrop += (uint32_t)(PltGetMillis() - firstReceiveTime) / AudioPacketDuration;
            }

            Limelog("Initial audio resync period: %d milliseconds\\n", packetsToDrop * AudioPacketDuration);
        }""", """        if (!receivedDataFromPeer) {
            int32_t waitingForAudioMs = pl_client_audio_sync_first_packet(audioSync,
                firstReceiveTime != 0 ? PltGetMillis() : 0);
            receivedDataFromPeer = true;
            Limelog("Received first audio packet after %d ms\\n", waitingForAudioMs);
            Limelog("Initial audio resync period: %llu milliseconds\\n",
                    (unsigned long long)pl_client_audio_sync_pending_packets(audioSync) * AudioPacketDuration);
        }""")
    text = once(text, """        if (packetsToDrop > 0) {
            // Only count actual audio data (not FEC) in the packets to drop calculation
            if (rtp->packetType == 97) {
                packetsToDrop--;
            }
            continue;
        }""", """        if (pl_client_audio_sync_should_drop(audioSync, rtp->packetType)) {
            continue;
        }""")
    text = once(text, """    if (packet != NULL) {
        free(packet);
    }
}""", """    if (packet != NULL) {
        free(packet);
    }
    pl_client_audio_sync_free(audioSync);
}""")
    return text
