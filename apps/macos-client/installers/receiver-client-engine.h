#pragma once

#include <Limelight.h>
#include <stddef.h>

using PiulinkPcmInit = int (*)(int, int);
using PiulinkPcmPlay = void (*)(const int16_t*, size_t);

class NvHTTP;
class QString;
class QGuiApplication;
class StreamingPreferences;
struct SDL_Window;

bool piulinkAuthenticateSharedRustHost(NvHTTP&, const QString& appVersion,
                                      PSTREAM_CONFIGURATION, PDECODER_RENDERER_CALLBACKS);
bool piulinkVerifiedSharedRustRoute(PSERVER_INFORMATION, uint16_t httpPort, uint16_t httpsPort);
int piulinkStartConnection(PSERVER_INFORMATION, PSTREAM_CONFIGURATION, PCONNECTION_LISTENER_CALLBACKS,
                           PDECODER_RENDERER_CALLBACKS, PAUDIO_RENDERER_CALLBACKS,
                           PiulinkPcmInit, PiulinkPcmPlay, bool verifiedRoute);
void piulinkStopConnection();
bool piulinkWaitForNextVideoFrame(VIDEO_FRAME_HANDLE*, PDECODE_UNIT*);
bool piulinkPollNextVideoFrame(VIDEO_FRAME_HANDLE*, PDECODE_UNIT*);
void piulinkCompleteVideoFrame(VIDEO_FRAME_HANDLE, int);
void piulinkWakeWaitForVideoFrame();
void piulinkRequestIdrFrame();
extern "C" int piulinkSendPiuLinkControl(int operation, int value);
bool piulinkGetEstimatedRttInfo(uint32_t*, uint32_t*);
int piulinkSendMouseMoveEvent(short, short);
int piulinkSendMousePositionEvent(short, short, short, short);
int piulinkSendMouseButtonEvent(char, int);
int piulinkSendKeyboardEvent(short, char, char);
int piulinkSendUtf8TextEvent(const char*, unsigned int);
int piulinkSendScrollEvent(signed char);
int piulinkSendHScrollEvent(signed char);
int piulinkSendHighResScrollEvent(short);
int piulinkSendHighResHScrollEvent(short);
int piulinkSendMultiControllerEvent(short, short, int, unsigned char, unsigned char, short, short, short, short);
uint32_t piulinkGetHostFeatureFlags();
int piulinkSendTouchEvent(uint8_t event, uint32_t pointer, float x, float y, float pressure,
                         float major, float minor, uint16_t rotation);
int piulinkSendPenEvent(uint8_t event, uint8_t tool, uint8_t buttons, float x, float y,
                       float pressure, float major, float minor, uint16_t rotation, uint8_t tilt);
int piulinkSendControllerArrivalEvent(uint8_t slot, uint16_t mask, uint8_t type, uint32_t buttons,
                                     uint16_t capabilities);
int piulinkSendControllerBatteryEvent(uint8_t slot, uint8_t state, uint8_t percentage);
int piulinkSendControllerMotionEvent(uint8_t slot, uint8_t type, float x, float y, float z);
int piulinkSendControllerTouchEvent(uint8_t slot, uint8_t event, uint32_t pointer, float x, float y,
                                   float pressure);

void piulinkMacStreamBarStart();
void piulinkMacStreamBarStop();
void piulinkMacStreamBarSendTelemetry(double fps, double renderedFps, double receivedMbps,
                                      double lossPercent, double rttMs, double hostMs,
                                      double decodeMs, double renderMs, int targetKbps,
                                      bool autoBitrateActive, int bitrateAck);

int piulinkMacRunNativeStreamCli(QGuiApplication& app, const QString& host,
                                 const QString& appName, StreamingPreferences* preferences);
int piulinkMacHeaderHeightPoints();
void piulinkMacPrepareInitialWindowGeometry(int& x, int& y, int& width, int& height, bool isFullscreen);
void piulinkMacAttachStreamWindow(SDL_Window* window, const char* hostName, const char* appName,
                                  bool initialHud, bool initialFullscreen);
void piulinkMacDetachStreamWindow();
void piulinkMacStreamPumpMainThread(SDL_Window* window);
void piulinkMacNotifyMouseActivity(SDL_Window* window, int mouseX, int mouseY);
void piulinkMacNotifyFirstFrame(int width, int height, int fps, const char* codecName);
int piulinkMacVideoTopInsetPoints(SDL_Window* window);
int piulinkMacVideoTopInsetPixels(SDL_Window* window, int drawableHeight);
