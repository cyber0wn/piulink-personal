#pragma once

#include <stdint.h>

typedef struct {
    uint32_t received_highest_sequence_number;
    uint32_t missing_packets;
    uint32_t received_data_packets;
    uint32_t received_parity_packets;
} PlAndroidVideoPacketStats;
typedef char PlAndroidVideoPacketStatsAbiSizeCheck[
        (sizeof(PlAndroidVideoPacketStats) == 4 * sizeof(uint32_t)) ? 1 : -1];

#define PL_ANDROID_VIDEO_STATS_FIRST_ACCEPTED_PACKET 1u
#define PL_ANDROID_VIDEO_STATS_NEW_HIGHEST_SEQUENCE  2u
#define PL_ANDROID_VIDEO_STATS_DATA_PACKET           4u

uint32_t pl_android_video_packet_stats(
        uint32_t sequence,
        uint32_t lowest_sequence,
        uint32_t first_parity_sequence,
        uint32_t pending_packet_count,
        const PlAndroidVideoPacketStats *before,
        PlAndroidVideoPacketStats *after);
