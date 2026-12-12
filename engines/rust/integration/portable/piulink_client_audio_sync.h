#pragma once
#include <stdbool.h>
#include <stdint.h>

typedef struct AudioStartupSync AudioStartupSync;
AudioStartupSync* pl_client_audio_sync_new(uint32_t packet_duration_ms,
                                            uint64_t first_receive_time_ms);
void pl_client_audio_sync_timeout(AudioStartupSync* state, uint32_t poll_timeout_ms);
int32_t pl_client_audio_sync_first_packet(AudioStartupSync* state, uint64_t now_ms);
bool pl_client_audio_sync_should_drop(AudioStartupSync* state, uint8_t packet_type);
uint64_t pl_client_audio_sync_pending_packets(const AudioStartupSync* state);
void pl_client_audio_sync_free(AudioStartupSync* state);
