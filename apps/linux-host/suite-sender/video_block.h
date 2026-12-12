#pragma once
#include <stddef.h>
#include <stdint.h>

extern "C" {
typedef struct { size_t data, parity, percentage, aligned_bytes, scratch_bytes; } PlVideoBlock;
bool pl_video_block_plan(size_t, size_t, size_t, size_t, PlVideoBlock *);
bool pl_video_block_fill(uint8_t *, size_t, size_t, size_t, uint8_t *, size_t, uint8_t **, size_t);
}
