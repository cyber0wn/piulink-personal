#ifndef PIULINK_ANDROID_VIDEO_PACKET_SEQUENCE_H
#define PIULINK_ANDROID_VIDEO_PACKET_SEQUENCE_H
#include <stdbool.h>
#include <stdint.h>
enum {
    PL_ANDROID_VIDEO_DROP_OLD_FRAME = 1,
    PL_ANDROID_VIDEO_CORRUPT_STREAM_SEQUENCE = 2,
    PL_ANDROID_VIDEO_FRAME_GAP = 4,
};
uint32_t pl_android_video_packet_sequence(uint32_t frame_index,
                                         uint32_t next_frame_number,
                                         uint32_t stream_packet_index,
                                         uint32_t last_packet_in_stream,
                                         bool is_start_of_frame,
                                         bool first_packet);
#endif
