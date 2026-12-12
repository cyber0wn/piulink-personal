#include "KeyMapping.h"
#include <assert.h>

int main(void)
{
    PLKeyMapping state = {0};
    assert(pl_key_mapping_event(&state, 'A', 0, 7, 1).send);
    pl_key_mapping_set(&state, 'A', 'B');
    pl_key_mapping_set(&state, 'C', 'B');
    pl_key_mapping_set(&state, 0xa2, 'X');
    pl_key_mapping_set(&state, 'S', 0xa3);

    PLMappedKey event = pl_key_mapping_event(&state, 'A', 1, 0, 1);
    assert(event.key == 'B' && event.send && event.flags == 0);
    assert(!pl_key_mapping_event(&state, 'C', 1, 0, 1).send);
    assert(!pl_key_mapping_event(&state, 'A', 0, 0, 1).send);
    event = pl_key_mapping_event(&state, 'C', 0, 0, 1);
    assert(event.key == 'B' && event.send);

    event = pl_key_mapping_event(&state, 0xa2, 1, 2, 0);
    assert(event.key == 'X' && event.modifiers == 0);
    assert(pl_key_mapping_event(&state, 'D', 1, 2, 1).modifiers == 0);
    assert(pl_key_mapping_event(&state, 'D', 0, 2, 1).modifiers == 0);
    assert(pl_key_mapping_event(&state, 0xa2, 0, 0, 0).send);
    event = pl_key_mapping_event(&state, 'S', 1, 0, 1);
    assert(event.key == 0xa3 && event.flags == 0 && event.modifiers == 0x12);
    assert(pl_key_mapping_event(&state, 'D', 1, 0, 1).modifiers == 2);
    pl_key_mapping_clear_keys(&state);
    assert(!pl_key_mapping_event(&state, 'S', 0, 0, 1).send);
    assert(pl_key_mapping_event(&state, 'S', 1, 0, 1).modifiers == 0x12);
    return 0;
}
