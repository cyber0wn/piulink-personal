#pragma once
#include <stdbool.h>
#include <stdint.h>

typedef struct VideoReceiveState VideoReceiveState;
typedef uint64_t (*PlVideoMillisCallback)(void);
VideoReceiveState* pl_video_receive_state_new(uint32_t timeout_ms);
bool pl_video_receive_poll_timeout(const VideoReceiveState* state, uint32_t poll_ms);
int32_t pl_video_receive_first_packet(const VideoReceiveState* state, uint64_t now_ms);
void pl_video_receive_frame_complete(const VideoReceiveState* state);
bool pl_video_receive_no_frame_expired(const VideoReceiveState* state, PlVideoMillisCallback get_now_ms);
bool pl_video_receive_has_first_packet(const VideoReceiveState* state);
void pl_video_receive_state_free(VideoReceiveState* state);
