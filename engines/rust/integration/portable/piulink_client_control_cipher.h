#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#define PL_CONTROL_HEADER 28
#define PL_CONTROL_V1_OFFSET 26

bool pl_client_control_seal(const uint8_t key[16], bool modern, uint64_t *sequence,
                            uint16_t kind, uint8_t *data, size_t len);
size_t pl_client_control_open(const uint8_t key[16], bool modern, uint8_t *data, size_t len);
