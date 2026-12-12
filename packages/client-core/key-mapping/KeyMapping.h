#ifndef PIULINK_KEY_MAPPING_H
#define PIULINK_KEY_MAPPING_H

#include <stdint.h>
#include <string.h>

typedef struct {
    uint8_t destination[256]; /* Zero represents an identity mapping. */
    uint8_t held[256];        /* The destination selected on each source press. */
    uint16_t owners[256];    /* Multiple sources may hold the same destination. */
    uint8_t active;
} PLKeyMapping;

typedef struct {
    uint8_t key;
    uint8_t modifiers;
    uint8_t flags;
    uint8_t send;
} PLMappedKey;

enum {
    PL_KEYPAD_CHARACTER_FLAG = 0x02, /* Rust Host key_scan.rs */
    PL_KEYPAD_CHARACTER_HELD = 0x0100 /* Client-only bit in legacy Qt's short key set. */
};

static inline int pl_keypad_character(uint8_t key)
{
    return (key >= 0x60 && key <= 0x69) || key == 0x6e;
}

static inline uint8_t pl_key_modifier(uint8_t key)
{
    switch (key) {
    case 0x10: case 0xa0: case 0xa1: return 1;
    case 0x11: case 0xa2: case 0xa3: return 2;
    case 0x12: case 0xa4: case 0xa5: return 4;
    case 0x5b: case 0x5c: return 8;
    default: return 0;
    }
}

static inline uint8_t pl_key_extended(uint8_t key)
{
    return (key >= 0x21 && key <= 0x28) || key == 0x2c || key == 0x2d || key == 0x2e ||
           (key >= 0x5b && key <= 0x5d) || key == 0x6f || key == 0x90 ||
           key == 0xa3 || key == 0xa5 ? 0x10 : 0;
}

static inline void pl_key_mapping_set(PLKeyMapping *map, uint8_t from, uint8_t to)
{
    if (from && to && from != to) {
        map->destination[from] = to;
        map->active = 1;
    }
}

static inline PLMappedKey pl_key_mapping_event(PLKeyMapping *map, uint8_t source, int down,
                                               uint8_t modifiers, uint8_t flags)
{
    PLMappedKey event = {source, modifiers, flags, 1};
    if (!map->active || !source) return event;

    uint8_t target = map->held[source];
    if (down) {
        if (target) {
            event.send = 0;
            return event;
        }
        target = map->destination[source] ? map->destination[source] : source;
        map->held[source] = target;
        event.send = (map->owners[target]++ == 0);
    } else {
        if (!target) {
            event.send = 0;
            return event;
        }
        map->held[source] = 0;
        event.send = (--map->owners[target] == 0);
    }
    uint8_t physical = pl_key_modifier(source);
    uint8_t remote = 0;
    for (unsigned i = 1; i < 256; ++i) {
        if (map->held[i]) {
            physical |= pl_key_modifier((uint8_t)i);
            remote |= pl_key_modifier(map->held[i]);
        }
    }
    event.key = target;
    event.modifiers = (modifiers & ~physical) | remote;
    if (target != source) {
        event.modifiers = (event.modifiers & ~0x10) | pl_key_extended(target);
        event.flags = 0;
    }
    return event;
}

static inline void pl_key_mapping_clear_keys(PLKeyMapping *map)
{
    memset(map->held, 0, sizeof(map->held));
    memset(map->owners, 0, sizeof(map->owners));
}

#endif
