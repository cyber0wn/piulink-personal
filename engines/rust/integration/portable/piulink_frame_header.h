#pragma once
#include <stdint.h>

typedef struct {
    uint8_t size, kind;
    uint16_t latency, tail;
} PlFrameHeader;
enum { PL_HEADER_KIND = 1, PL_HEADER_LATENCY = 2, PL_HEADER_TAIL = 4, PL_HEADER_COMPLETE = 8 };
uint8_t pl_inspect_header(const uint8_t* data, uint32_t length, const int version[4], PlFrameHeader* out);
