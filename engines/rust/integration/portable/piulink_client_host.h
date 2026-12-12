#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
typedef struct { const uint16_t* data; size_t len; } PiuLinkHostText;
typedef struct { PiuLinkHostText text; uint16_t port; } PiuLinkHostAddress;
uint32_t pl_client_host_route_mask(const PiuLinkHostAddress* routes, size_t count);
uint8_t pl_client_host_match(PiuLinkHostText query, const PiuLinkHostText* aliases, size_t count);
bool pl_client_host_defer_manual(size_t pinned_matches, uint8_t match_kind);
bool pl_client_host_accept(PiuLinkHostText expected, PiuLinkHostText observed, uint8_t match_kind, bool online);
#ifdef __cplusplus
}
#endif
