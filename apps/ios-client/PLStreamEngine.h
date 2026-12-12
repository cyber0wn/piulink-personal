#pragma once

#import <Foundation/Foundation.h>
#import <TargetConditionals.h>
#include "Limelight.h"

#if !TARGET_OS_TV
#include <stdint.h>

static NSString *const PLSharedRustClientPreference = @"PiuLink.SharedRustClient";
static NSString *const PLBitrateModePreference = @"PiuLink.BitrateMode";

static inline NSInteger PLBitrateMode(NSUserDefaults *defaults) {
    NSInteger mode = [defaults integerForKey:PLBitrateModePreference];
    return mode >= 0 && mode <= 3 ? mode : 0;
}

static inline BOOL PLSharedRustClientEnabled(NSUserDefaults *defaults) {
    return [defaults objectForKey:PLSharedRustClientPreference] == nil ||
        [defaults boolForKey:PLSharedRustClientPreference];
}

static inline BOOL PLSharedRustMediaEligible(unsigned int formats, int audioConfiguration) {
    const unsigned int supportedFormats = VIDEO_FORMAT_H264 | VIDEO_FORMAT_H265;
    return formats != 0 && !(formats & ~supportedFormats) &&
        audioConfiguration == AUDIO_CONFIGURATION_STEREO;
}

static inline BOOL PLSharedRustHostSupportsSelectedVideo(unsigned int formats, unsigned int hostModes) {
    return ((formats & VIDEO_FORMAT_H264) && (hostModes & SCM_H264)) ||
        ((formats & VIDEO_FORMAT_H265) && (hostModes & SCM_HEVC));
}
bool PLRustSessionActive(void);
int PLStartRustSession(PSERVER_INFORMATION server, PSTREAM_CONFIGURATION config,
    PCONNECTION_LISTENER_CALLBACKS listener, PDECODER_RENDERER_CALLBACKS video,
    int (*initPcm)(int, int), void (*playPcm)(const int16_t *, size_t), void (*cleanupPcm)(void));
void PLStopRustSession(void);
void PLUpdateRustFrameRate(int fps);
void PLSendPiuLinkControl(int op, int value);
void PLInterruptRustSession(void);
bool PLPollRustVideoFrame(VIDEO_FRAME_HANDLE *handle, PDECODE_UNIT *unit);
void PLCompleteRustVideoFrame(VIDEO_FRAME_HANDLE handle, int status);
int PLPendingRustVideoFrames(void);
void PLRequestIdrFrame(void);
bool PLGetEstimatedRttInfo(uint32_t *rtt, uint32_t *variance);
void PLSetPictureInPictureAudioPaused(BOOL paused);

int PLSendMouseMoveEvent(short dx, short dy);
int PLSendMousePositionEvent(short x, short y, short width, short height);
int PLSendMouseButtonEvent(char action, int button);
int PLSendKeyboardEvent(short code, char action, char modifiers);
int PLSendKeyboardEvent2(short code, char action, char modifiers, char flags);
int PLSendUtf8TextEvent(const char *text, unsigned int length);
int PLSendScrollEvent(signed char clicks);
int PLSendHScrollEvent(signed char clicks);
int PLSendHighResScrollEvent(short clicks);
int PLSendHighResHScrollEvent(short clicks);
int PLSendMultiControllerEvent(short slot, short mask, int buttons, unsigned char lt, unsigned char rt,
    short lx, short ly, short rx, short ry);

uint32_t PLGetHostFeatureFlags(void);
int PLSendPenEvent(uint8_t event, uint8_t tool, uint8_t buttons, float x, float y,
    float pressure, float major, float minor, uint16_t rotation, uint8_t tilt);
int PLSendControllerArrivalEvent(uint8_t slot, uint16_t activeMask, uint8_t controllerType,
    uint32_t buttons, uint16_t capabilities);
int PLSendControllerBatteryEvent(uint8_t slot, uint8_t batteryState, uint8_t batteryPercentage);
int PLSendControllerMotionEvent(uint8_t slot, uint8_t motionType, float x, float y, float z);
int PLSendControllerTouchEvent(uint8_t slot, uint8_t event, uint32_t pointer, float x, float y, float pressure);
#else
#define PLRequestIdrFrame LiRequestIdrFrame
#define PLGetEstimatedRttInfo LiGetEstimatedRttInfo
#define PLSendMouseMoveEvent LiSendMouseMoveEvent
#define PLSendMousePositionEvent LiSendMousePositionEvent
#define PLSendMouseButtonEvent LiSendMouseButtonEvent
#define PLSendKeyboardEvent LiSendKeyboardEvent
#define PLSendKeyboardEvent2 LiSendKeyboardEvent2
#define PLSendUtf8TextEvent LiSendUtf8TextEvent
#define PLSendScrollEvent LiSendScrollEvent
#define PLSendHScrollEvent LiSendHScrollEvent
#define PLSendHighResScrollEvent LiSendHighResScrollEvent
#define PLSendHighResHScrollEvent LiSendHighResHScrollEvent
#define PLSendMultiControllerEvent LiSendMultiControllerEvent
#define PLGetHostFeatureFlags LiGetHostFeatureFlags
#define PLSendPenEvent LiSendPenEvent
#define PLSendControllerArrivalEvent LiSendControllerArrivalEvent
#define PLSendControllerBatteryEvent LiSendControllerBatteryEvent
#define PLSendControllerMotionEvent LiSendControllerMotionEvent
#define PLSendControllerTouchEvent LiSendControllerTouchEvent
#endif
