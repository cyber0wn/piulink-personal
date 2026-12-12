#pragma once

#include <stdbool.h>
#include <stdint.h>

typedef struct {
    int32_t (*start)(void*, int32_t);
    void (*starting)(int32_t);
    void (*complete)(int32_t);
    void (*failed)(int32_t, int32_t);
    void (*address_ready)(void);
    int32_t (*mouse_move)(int16_t, int16_t);
    void (*sleep)(uint32_t);
    void (*connected)(void);
} PiuLinkConnectionOps;

int32_t pl_client_connection_start(int32_t* stage, const PiuLinkConnectionOps* ops, void* context);
void pl_client_connection_unwind(int32_t* stage, void (*stop)(int32_t));
int32_t pl_client_connection_resolve(uint16_t rtsp_port, int32_t (*resolve)(void*, uint16_t),
    void (*sleep)(uint32_t), void* context);
int32_t pl_client_connection_packet_cap(bool nat64, bool private_address, bool ipv4);
