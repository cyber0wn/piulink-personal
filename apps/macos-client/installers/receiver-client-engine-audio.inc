int Session::arInitRustPcm(int rate, int samples)
{
    if (rate != 48000 || samples < 1 || samples > 5760) {
        return -1;
    }
    auto* session = s_ActiveSession;
    OPUS_MULTISTREAM_CONFIGURATION config = {};
    config.sampleRate = rate;
    config.samplesPerFrame = samples;
    config.channelCount = 2;
    session->m_ActiveAudioConfig = config;
    session->m_AudioRenderer = session->createAudioRenderer(&config);
    return 0;
}

void Session::arPlayRustPcm(const int16_t* data, size_t count)
{
    auto* session = s_ActiveSession;
    auto* renderer = session->m_AudioRenderer;
    if (session->m_AudioMuted || !renderer ||
        count != static_cast<size_t>(session->m_ActiveAudioConfig.samplesPerFrame) * 2) {
        return;
    }

    const int needed = static_cast<int>(count) * renderer->getAudioBufferSampleSize();
    int available = needed;
    void* buffer = renderer->getAudioBuffer(&available);
    if (!buffer || available < needed) {
        return;
    }
    if (renderer->getAudioBufferFormat() == IAudioRenderer::AudioFormat::Float32NE) {
        auto* output = static_cast<float*>(buffer);
        for (size_t i = 0; i < count; i++) {
            output[i] = data[i] / 32768.0f;
        }
    }
    else {
        SDL_memcpy(buffer, data, needed);
    }
    if (!renderer->submitAudio(needed)) {
        delete renderer;
        session->m_AudioRenderer = nullptr;
    }
}
