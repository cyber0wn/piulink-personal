#pragma once
#include <stdint.h>
#ifdef PIULINK_USB_IMPLEMENTATION
#define PIULINK_USB __declspec(dllexport)
#else
#define PIULINK_USB __declspec(dllimport)
#endif
#ifdef __cplusplus
extern "C" {
#endif
/* Windows x64 C ABI. Callers serialize operations on each handle.
 * Probe bits and device kinds: 1=UAC1 microphone (slot 0), 2=DualSense HID (slots 0..15).
 * All integer predicates return 1 for success and 0 otherwise. */
PIULINK_USB uint32_t piulink_usb_probe(void);
PIULINK_USB void *piulink_usb_open(uint32_t kind, uint32_t slot);
PIULINK_USB int32_t piulink_usb_alive(void *device);
PIULINK_USB int32_t piulink_usb_pcm_requested(void *device);
PIULINK_USB int32_t piulink_usb_pcm(void *device,const int16_t *mono_48khz,uint32_t frames);
PIULINK_USB int32_t piulink_usb_pad(void *device,uint32_t buttons,uint8_t lt,uint8_t rt,int16_t lx,int16_t ly,int16_t rx,int16_t ry);
PIULINK_USB int32_t piulink_usb_feedback(void *device,uint8_t weak_strong_red_green_blue[5]);
/* Additional DualSense operations. Trigger output is valid flags (left=8, right=4),
 * then left and right effect blocks of 11 bytes each (mode followed by 10 raw bytes). */
PIULINK_USB int32_t piulink_usb_pad_touch(void *device,uint8_t event,uint32_t pointer,float x,float y);
PIULINK_USB int32_t piulink_usb_pad_motion(void *device,uint8_t kind,float x,float y,float z);
PIULINK_USB int32_t piulink_usb_pad_battery(void *device,uint8_t kind,uint8_t percentage);
PIULINK_USB int32_t piulink_usb_pad_triggers(void *device,uint8_t flags_left_right[23]);
PIULINK_USB void piulink_usb_close(void *device);
#ifdef __cplusplus
}
#endif
