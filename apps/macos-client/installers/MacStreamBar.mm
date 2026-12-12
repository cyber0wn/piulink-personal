#import <AppKit/AppKit.h>
#import <Foundation/Foundation.h>
#import <QuartzCore/QuartzCore.h>

#if defined(__aarch64__)
#include <arm_acle.h>
#endif

#include "receiver-client-engine.h"

#include "backend/computermanager.h"
#include "cli/startstream.h"
#include "settings/streamingpreferences.h"
#include "streaming/session.h"

extern "C" {
#include "piulink_client_stream_bar.h"
#include "piulink_portable.h"
}

#include <SDL.h>
#include <SDL_syswm.h>

#include <algorithm>
#include <atomic>
#include <cerrno>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <mutex>
#include <pthread.h>
#include <string>
#include <sys/socket.h>
#include <sys/un.h>
#include <thread>
#include <unistd.h>
#include <vector>

#include <QGuiApplication>
#include <QThreadPool>
#include <QTimer>

namespace {

constexpr int kHeaderHeightPt = 44;

// PiuLink Matte Dark palette (aligned 1:1 with windows-player/src/chrome.rs & loading.rs)
NSColor* plColorTitle()       { return [NSColor colorWithSRGBRed:16 / 255.0 green:17 / 255.0 blue:19 / 255.0 alpha:1.0]; }
NSColor* plColorVideoMatte()  { return [NSColor colorWithSRGBRed:11 / 255.0 green:12 / 255.0 blue:14 / 255.0 alpha:1.0]; }
NSColor* plColorCard(CGFloat a = 1.0) { return [NSColor colorWithSRGBRed:28 / 255.0 green:30 / 255.0 blue:34 / 255.0 alpha:a]; }
NSColor* plColorPillIdle()    { return [NSColor colorWithSRGBRed:42 / 255.0 green:44 / 255.0 blue:50 / 255.0 alpha:1.0]; }
NSColor* plColorPillHover()   { return [NSColor colorWithSRGBRed:56 / 255.0 green:59 / 255.0 blue:67 / 255.0 alpha:1.0]; }
NSColor* plColorBorder(CGFloat a = 1.0) { return [NSColor colorWithSRGBRed:52 / 255.0 green:54 / 255.0 blue:60 / 255.0 alpha:a]; }
NSColor* plColorAccent()      { return [NSColor colorWithSRGBRed:242 / 255.0 green:242 / 255.0 blue:245 / 255.0 alpha:1.0]; }
NSColor* plColorOnAccent()    { return [NSColor colorWithSRGBRed:20 / 255.0 green:21 / 255.0 blue:23 / 255.0 alpha:1.0]; }
NSColor* plColorEmerald()     { return [NSColor colorWithSRGBRed:48 / 255.0 green:209 / 255.0 blue:88 / 255.0 alpha:1.0]; }
NSColor* plColorEmeraldPill() { return [NSColor colorWithSRGBRed:27 / 255.0 green:45 / 255.0 blue:34 / 255.0 alpha:0.96]; }
NSColor* plColorDanger()      { return [NSColor colorWithSRGBRed:255 / 255.0 green:105 / 255.0 blue:97 / 255.0 alpha:1.0]; }
NSColor* plColorDangerPill()  { return [NSColor colorWithSRGBRed:54 / 255.0 green:32 / 255.0 blue:32 / 255.0 alpha:0.96]; }
NSColor* plColorFg()          { return [NSColor colorWithSRGBRed:244 / 255.0 green:244 / 255.0 blue:246 / 255.0 alpha:1.0]; }
NSColor* plColorMuted()       { return [NSColor colorWithSRGBRed:158 / 255.0 green:159 / 255.0 blue:167 / 255.0 alpha:1.0]; }

struct MacDisplayItem {
    std::string key;
    std::string name;
    bool isVirtual = false;
    bool isCapture = false;
    bool isActive = false;
    bool captureAllowed = false;
};

struct MacStreamUiState {
    std::string hostLabel = "远程桌面";
    std::string appLabel = "Desktop";
    std::string codecName = "HEVC";
    bool hasFirstFrame = false;
    std::string waitHeading = "正在连接";
    std::string waitDetail = "正在准备远程桌面…";
    std::string failureDetail;
    bool muted = false;
    bool micAvailable = false;
    std::string mic = "off";
    std::string micDetail;
    bool hud = false;
    bool localCursor = true;
    bool compact = false;
    bool fullscreen = false;
    bool autoBitrate = true;
    int bitrateKbps = 20000;
    int ceilingKbps = 20000;
    bool canRestoreAuto = true;
    std::string bitrateStatus;
    std::string displayStatus;
    std::vector<MacDisplayItem> displays;
    std::vector<std::string> resolutions;
    std::vector<int> fpsList;
    int currentW = 0;
    int currentH = 0;
    int currentFps = 0;
    bool canCreateVirtual = false;
    bool canChangeMode = false;
};

struct MacTelemetryState {
    double fps = 0;
    double renderedFps = 0;
    double receivedMbps = 0;
    double lossPercent = 0;
    double rttMs = 0;
    double hostMs = 0;
    double decodeMs = 0;
    double renderMs = 0;
    int targetKbps = 0;
    bool autoBitrateActive = false;
    int bitrateAck = 0;
};

std::mutex gStateMutex;
MacStreamUiState gUiState;
MacTelemetryState gTelemetry;
std::atomic<bool> gRunning{false};
std::atomic<bool> gUiDirty{true};
std::atomic<bool> gCompactActive{false};
std::atomic<bool> gFullscreenActive{false};
// The receiver owns the descriptor. Writers and shutdown borrow it under this lock.
std::mutex gSocketMutex;
int gSocketFd = -1;
std::thread gIpcThread;
SDL_Window* gAttachedSdlWindow = nullptr;

// Only headless loopback tests are headless. Never treat PIULINK_QT_HEADLESS as headless!
bool isHeadlessLoopbackMode() {
    const char* loopback = std::getenv("PIULINK_TEST_HEADLESS_LOOPBACK");
    return loopback && std::strcmp(loopback, "1") == 0;
}

NSWindow* cocoaWindowFromSdl(SDL_Window* sdlWindow) {
    if (!sdlWindow) return nil;
    SDL_SysWMinfo info;
    SDL_VERSION(&info.version);
    if (SDL_GetWindowWMInfo(sdlWindow, &info) && info.subsystem == SDL_SYSWM_COCOA) {
        return info.info.cocoa.window;
    }
    return nil;
}

void wakeCocoaEventLoop() {
    gUiDirty.store(true, std::memory_order_release);
    if (isHeadlessLoopbackMode()) return;
    dispatch_async(dispatch_get_main_queue(), ^{
        @autoreleasepool {
            NSEvent* wake = [NSEvent otherEventWithType:NSEventTypeApplicationDefined
                                               location:NSZeroPoint
                                          modifierFlags:0
                                              timestamp:0
                                           windowNumber:0
                                                context:nil
                                                subtype:0x504C
                                                  data1:0
                                                  data2:0];
            if (wake) {
                [NSApp postEvent:wake atStart:NO];
            }
        }
    });
}

std::string resolveIpcPath() {
    const char* envPath = std::getenv("PIULINK_STREAM_IPC");
    if (envPath && envPath[0] != '\0') {
        return std::string(envPath);
    }
    const char* tmpDir = std::getenv("TMPDIR");
    std::string base = (tmpDir && tmpDir[0] != '\0') ? tmpDir : "/tmp/";
    if (base.back() != '/') {
        base.push_back('/');
    }
    char buf[256];
    std::snprintf(buf, sizeof(buf), "%spiulink-stream-%d.sock", base.c_str(), static_cast<int>(getppid()));
    return std::string(buf);
}

void writeJsonLine(NSDictionary* dict) {
    if (!dict) return;
    @autoreleasepool {
        NSError* error = nil;
        NSData* data = [NSJSONSerialization dataWithJSONObject:dict options:0 error:&error];
        if (!data || error) return;
        NSMutableData* line = [NSMutableData dataWithData:data];
        const char newline = '\n';
        [line appendBytes:&newline length:1];

        std::lock_guard<std::mutex> lock(gSocketMutex);
        int fd = gSocketFd;
        if (fd < 0 || !gRunning.load()) return;
        const uint8_t* bytes = static_cast<const uint8_t*>(line.bytes);
        size_t remaining = line.length;
        while (remaining > 0) {
            ssize_t written = ::send(fd, bytes, remaining, 0);
            if (written <= 0) {
                if (written < 0 && errno == EINTR) continue;
                ::shutdown(fd, SHUT_RDWR);
                break;
            }
            bytes += written;
            remaining -= static_cast<size_t>(written);
        }
    }
}

void sendActionJson(const char* cmd, id value) {
    @autoreleasepool {
        NSMutableDictionary* dict = [NSMutableDictionary dictionaryWithObjectsAndKeys:
            @"action", @"type",
            [NSString stringWithUTF8String:cmd], @"cmd",
            nil];
        if (value) {
            dict[@"value"] = value;
        }
        writeJsonLine(dict);
    }
}

int micStringToEnum(const std::string& mic) {
    if (mic == "starting") return PL_STREAM_MIC_STARTING;
    if (mic == "on") return PL_STREAM_MIC_ON;
    if (mic == "stopping") return PL_STREAM_MIC_STOPPING;
    if (mic == "failed") return PL_STREAM_MIC_FAILED;
    return PL_STREAM_MIC_OFF;
}

void syncRustStateLocked() {
    PlStreamControlState ctrl = {};
    ctrl.chinese = true;
    ctrl.fullscreen = gUiState.fullscreen;
    ctrl.stats = gUiState.hud;
    ctrl.muted = gUiState.muted;
    ctrl.local_cursor = gUiState.localCursor;
    ctrl.local_cursor_available = true;
    ctrl.compact = gUiState.compact;
    ctrl.live_display = !gUiState.displays.empty() || !gUiState.resolutions.empty();
    ctrl.mic_state = micStringToEnum(gUiState.mic);
    pl_client_stream_controls_set(&ctrl);
    pl_client_stream_controls_set_mic(ctrl.mic_state, gUiState.micDetail.c_str());

    PlStreamBitrateState br = {};
    if (pl_client_stream_bitrate_state(&br)) {
        if (gUiState.ceilingKbps > 0) {
            pl_client_stream_bitrate_set_ceiling(gUiState.ceilingKbps, gUiState.canRestoreAuto);
        }
        if (gUiState.bitrateKbps > 0) {
            pl_client_stream_bitrate_confirm(gUiState.bitrateKbps, gUiState.autoBitrate, true);
        }
    }
}

void applyEngineAudioMute(bool muted) {
    if (Session* s = Session::get()) {
        s->setAudioMuted(muted);
    }
}

void applyEngineLocalCursor(bool showLocal) {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (Session* s = Session::get()) {
            s->setLocalCursorVisible(showLocal);
        } else {
            SDL_ShowCursor(showLocal ? SDL_ENABLE : SDL_DISABLE);
        }
    });
}

} // namespace

// ============================================================================
// Custom Drawn PiuLink Monitor Icon Badge (matches chrome.rs::monitor_colored)
// ============================================================================
@interface PiuLinkMonitorBadgeView : NSView
@property(nonatomic, assign) CGFloat cornerRadius;
@property(nonatomic, assign) BOOL showStatusDot;
@property(nonatomic, assign) BOOL isDangerDot;
@end

@implementation PiuLinkMonitorBadgeView
- (instancetype)initWithFrame:(NSRect)frameRect radius:(CGFloat)radius {
    self = [super initWithFrame:frameRect];
    if (self) {
        _cornerRadius = radius;
        _showStatusDot = NO;
        _isDangerDot = NO;
        self.wantsLayer = YES;
    }
    return self;
}

- (NSView*)hitTest:(NSPoint)point {
    (void)point;
    return nil;
}

- (void)drawRect:(NSRect)dirtyRect {
    (void)dirtyRect;
    NSRect b = self.bounds;
    NSBezierPath* outer = [NSBezierPath bezierPathWithRoundedRect:b xRadius:_cornerRadius yRadius:_cornerRadius];
    [plColorAccent() setFill];
    [outer fill];

    CGFloat w = NSWidth(b);
    CGFloat h = NSHeight(b);
    NSRect screen = NSMakeRect(w * 0.20, h * 0.34, w * 0.60, h * 0.42);
    NSBezierPath* screenPath = [NSBezierPath bezierPathWithRoundedRect:screen xRadius:w * 0.08 yRadius:w * 0.08];
    screenPath.lineWidth = std::max(1.4, w * 0.075);
    [plColorOnAccent() setStroke];
    [screenPath stroke];

    NSBezierPath* stand = [NSBezierPath bezierPath];
    stand.lineWidth = std::max(1.4, w * 0.075);
    stand.lineCapStyle = NSLineCapStyleRound;
    [stand moveToPoint:NSMakePoint(w * 0.50, h * 0.33)];
    [stand lineToPoint:NSMakePoint(w * 0.50, h * 0.20)];
    [stand moveToPoint:NSMakePoint(w * 0.34, h * 0.20)];
    [stand lineToPoint:NSMakePoint(w * 0.66, h * 0.20)];
    [stand stroke];

    if (_showStatusDot) {
        CGFloat dotR = std::max(3.5, w * 0.12);
        NSRect dotRect = NSMakeRect(NSMaxX(b) - dotR * 2.0 - 1.5, 1.5, dotR * 2.0, dotR * 2.0);
        [[NSColor colorWithSRGBRed:28 / 255.0 green:30 / 255.0 blue:34 / 255.0 alpha:1.0] setFill];
        [[NSBezierPath bezierPathWithOvalInRect:NSInsetRect(dotRect, -1.5, -1.5)] fill];
        [(_isDangerDot ? plColorDanger() : plColorEmerald()) setFill];
        [[NSBezierPath bezierPathWithOvalInRect:dotRect] fill];
    }
}
@end

// ============================================================================
// Custom Matte Capsule Pill Button (crisp hover, active emerald, danger, menu)
// ============================================================================
typedef NS_ENUM(NSInteger, PiuLinkPillStyle) {
    PiuLinkPillStyleStandard = 0,
    PiuLinkPillStyleActiveEmerald = 1,
    PiuLinkPillStyleDanger = 2,
    PiuLinkPillStylePrimary = 3,
};

@interface PiuLinkCapsuleButton : NSView
@property(nonatomic, copy) NSString* titleText;
@property(nonatomic, assign) PiuLinkPillStyle pillStyle;
@property(nonatomic, assign) BOOL showsMenuArrow;
@property(nonatomic, assign) id target;
@property(nonatomic, assign) SEL action;
@property(nonatomic, assign) BOOL hovered;
@property(nonatomic, assign) BOOL pressed;
@property(nonatomic, retain) NSTrackingArea* trackingArea;
@end

@implementation PiuLinkCapsuleButton

- (instancetype)initWithFrame:(NSRect)frame title:(NSString*)title style:(PiuLinkPillStyle)style menuArrow:(BOOL)arrow {
    self = [super initWithFrame:frame];
    if (self) {
        _titleText = [title copy];
        _pillStyle = style;
        _showsMenuArrow = arrow;
        self.wantsLayer = YES;
    }
    return self;
}

- (void)dealloc {
    [_titleText release];
    [_trackingArea release];
    [super dealloc];
}

- (BOOL)acceptsFirstMouse:(NSEvent*)event {
    (void)event;
    return YES;
}

- (BOOL)mouseDownCanMoveWindow {
    return NO;
}

- (void)updateTrackingAreas {
    [super updateTrackingAreas];
    if (_trackingArea) {
        [self removeTrackingArea:_trackingArea];
        [_trackingArea release];
        _trackingArea = nil;
    }
    _trackingArea = [[NSTrackingArea alloc]
        initWithRect:self.bounds
             options:NSTrackingMouseEnteredAndExited | NSTrackingActiveAlways | NSTrackingInVisibleRect
               owner:self
            userInfo:nil];
    [self addTrackingArea:_trackingArea];
}

- (void)setTitleText:(NSString*)titleText {
    if (_titleText == titleText || [_titleText isEqualToString:titleText]) return;
    [_titleText release];
    _titleText = [titleText copy];
    [self setNeedsDisplay:YES];
}

- (void)setPillStyle:(PiuLinkPillStyle)pillStyle {
    if (_pillStyle == pillStyle) return;
    _pillStyle = pillStyle;
    [self setNeedsDisplay:YES];
}

- (void)mouseEntered:(NSEvent*)event {
    (void)event;
    _hovered = YES;
    SDL_ShowCursor(SDL_ENABLE);
    [self setNeedsDisplay:YES];
}

- (void)mouseExited:(NSEvent*)event {
    (void)event;
    _hovered = NO;
    _pressed = NO;
    [self setNeedsDisplay:YES];
}

- (void)mouseDown:(NSEvent*)event {
    (void)event;
    _pressed = YES;
    [self setNeedsDisplay:YES];
    // For pop-up menu buttons, trigger immediately on mouseDown for native macOS feel
    if (_showsMenuArrow && _target && _action) {
        _pressed = NO;
        [self setNeedsDisplay:YES];
        [_target performSelector:_action withObject:self];
    }
}

- (void)mouseUp:(NSEvent*)event {
    if (!_pressed) return;
    _pressed = NO;
    NSPoint winPt = (event && event.window == self.window && self.window != nil)
        ? event.locationInWindow
        : (self.window ? [self.window mouseLocationOutsideOfEventStream] : (event ? event.locationInWindow : NSZeroPoint));
    NSPoint pt = [self convertPoint:winPt fromView:nil];
    [self setNeedsDisplay:YES];
    if (!_showsMenuArrow && NSPointInRect(pt, NSInsetRect(self.bounds, -4.0, -4.0)) && _target && _action) {
        [_target performSelector:_action withObject:self];
    }
}

- (void)drawRect:(NSRect)dirtyRect {
    (void)dirtyRect;
    NSRect r = NSInsetRect(self.bounds, 0.5, 0.5);
    CGFloat radius = NSHeight(r) * 0.5;

    NSColor* fill = plColorPillIdle();
    NSColor* ink = plColorFg();
    NSColor* border = plColorBorder();

    switch (_pillStyle) {
    case PiuLinkPillStyleDanger:
        if (_hovered || _pressed) {
            fill = plColorDanger();
            ink = plColorOnAccent();
            border = plColorDanger();
        } else {
            fill = plColorDangerPill();
            ink = plColorDanger();
            border = [plColorDanger() colorWithAlphaComponent:0.65];
        }
        break;
    case PiuLinkPillStyleActiveEmerald:
        fill = _hovered ? [plColorEmerald() colorWithAlphaComponent:0.26] : plColorEmeraldPill();
        ink = plColorEmerald();
        border = [plColorEmerald() colorWithAlphaComponent:0.75];
        break;
    case PiuLinkPillStylePrimary:
        fill = _hovered ? [plColorAccent() colorWithAlphaComponent:0.90] : plColorAccent();
        ink = plColorOnAccent();
        border = plColorAccent();
        break;
    case PiuLinkPillStyleStandard:
    default:
        if (_pressed) {
            fill = plColorAccent();
            ink = plColorOnAccent();
            border = plColorAccent();
        } else if (_hovered) {
            fill = plColorPillHover();
            ink = plColorFg();
            border = [NSColor colorWithWhite:1.0 alpha:0.22];
        }
        break;
    }

    NSBezierPath* path = [NSBezierPath bezierPathWithRoundedRect:r xRadius:radius yRadius:radius];
    [fill setFill];
    [path fill];
    if (border) {
        path.lineWidth = 1.0;
        [border setStroke];
        [path stroke];
    }

    NSDictionary* attrs = @{
        NSFontAttributeName: [NSFont systemFontOfSize:12.0 weight:NSFontWeightSemibold],
        NSForegroundColorAttributeName: ink,
    };
    NSSize textSize = [_titleText sizeWithAttributes:attrs];
    CGFloat arrowReserve = _showsMenuArrow ? 13.0 : 0.0;
    CGFloat textX = std::floor((NSWidth(self.bounds) - arrowReserve - textSize.width) * 0.5);
    CGFloat textY = std::floor((NSHeight(self.bounds) - textSize.height) * 0.5);
    [_titleText drawAtPoint:NSMakePoint(textX, textY) withAttributes:attrs];

    if (_showsMenuArrow) {
        CGFloat cx = NSWidth(self.bounds) - 13.0;
        CGFloat cy = NSHeight(self.bounds) * 0.5;
        NSBezierPath* arrow = [NSBezierPath bezierPath];
        arrow.lineWidth = 1.5;
        arrow.lineCapStyle = NSLineCapStyleRound;
        arrow.lineJoinStyle = NSLineJoinStyleRound;
        [arrow moveToPoint:NSMakePoint(cx - 3.5, cy + 1.5)];
        [arrow lineToPoint:NSMakePoint(cx, cy - 2.0)];
        [arrow lineToPoint:NSMakePoint(cx + 3.5, cy + 1.5)];
        [ink setStroke];
        [arrow stroke];
    }
}

@end

// ============================================================================
// Draggable Matte Header Bar Container
// ============================================================================
@interface PiuLinkHeaderBarView : NSView
@end

@implementation PiuLinkHeaderBarView
- (BOOL)acceptsFirstMouse:(NSEvent*)event {
    (void)event;
    return YES;
}

- (void)mouseEntered:(NSEvent*)event {
    (void)event;
    SDL_ShowCursor(SDL_ENABLE);
}

- (void)mouseDown:(NSEvent*)event {
    SDL_ShowCursor(SDL_ENABLE);
    if (event.clickCount == 2) {
        [self.window zoom:nil];
        return;
    }
    [self.window performWindowDragWithEvent:event];
}

- (void)drawRect:(NSRect)dirtyRect {
    (void)dirtyRect;
    [plColorTitle() setFill];
    NSRectFill(self.bounds);
    [plColorBorder() setFill];
    NSRectFill(NSMakeRect(0, 0, NSWidth(self.bounds), 1.0));
}
@end

// ============================================================================
// Centered Matte Loading / Waiting Card (matches windows-player/src/loading.rs)
// ============================================================================
@interface PiuLinkLoadingCardView : NSView
@property(nonatomic, retain) PiuLinkMonitorBadgeView* badgeView;
@property(nonatomic, retain) NSTextField* headingField;
@property(nonatomic, retain) NSTextField* detailField;
@property(nonatomic, retain) PiuLinkCapsuleButton* leaveButton;
@property(nonatomic, assign) CGFloat progressPhase;
@property(nonatomic, assign) BOOL hasFailure;
@end

@implementation PiuLinkLoadingCardView

- (instancetype)initWithFrame:(NSRect)frame target:(id)target cancelAction:(SEL)action {
    self = [super initWithFrame:frame];
    if (self) {
        self.wantsLayer = YES;
        _badgeView = [[PiuLinkMonitorBadgeView alloc] initWithFrame:NSMakeRect(0, 0, 40, 40) radius:12.0];
        _badgeView.showStatusDot = YES;
        [self addSubview:_badgeView];

        _headingField = [[NSTextField labelWithString:@"正在连接"] retain];
        _headingField.font = [NSFont systemFontOfSize:22.0 weight:NSFontWeightBold];
        _headingField.textColor = plColorFg();
        _headingField.lineBreakMode = NSLineBreakByTruncatingTail;
        [self addSubview:_headingField];

        _detailField = [[NSTextField wrappingLabelWithString:@"正在准备远程桌面…"] retain];
        _detailField.font = [NSFont systemFontOfSize:13.0 weight:NSFontWeightRegular];
        _detailField.textColor = plColorMuted();
        _detailField.maximumNumberOfLines = 3;
        [self addSubview:_detailField];

        _leaveButton = [[PiuLinkCapsuleButton alloc] initWithFrame:NSMakeRect(0, 0, 108, 34)
                                                             title:@"取消连接"
                                                             style:PiuLinkPillStyleStandard
                                                         menuArrow:NO];
        _leaveButton.target = target;
        _leaveButton.action = action;
        [self addSubview:_leaveButton];
    }
    return self;
}

- (void)dealloc {
    [_badgeView release];
    [_headingField release];
    [_detailField release];
    [_leaveButton release];
    [super dealloc];
}

- (NSRect)cardRect {
    CGFloat w = std::min<CGFloat>(440.0, std::max<CGFloat>(280.0, NSWidth(self.bounds) - 32.0));
    CGFloat h = std::min<CGFloat>(226.0, std::max<CGFloat>(196.0, NSHeight(self.bounds) - 24.0));
    CGFloat x = std::floor((NSWidth(self.bounds) - w) * 0.5);
    CGFloat y = std::floor((NSHeight(self.bounds) - h) * 0.5);
    return NSMakeRect(x, y, w, h);
}

- (void)resizeSubviewsWithOldSize:(NSSize)oldSize {
    (void)oldSize;
    [self layoutCardSubviews];
}

- (void)layoutCardSubviews {
    NSRect card = [self cardRect];
    CGFloat pad = 26.0;
    CGFloat contentW = NSWidth(card) - pad * 2.0;

    // AppKit y=0 at bottom
    CGFloat badgeTopY = NSMaxY(card) - 24.0 - 40.0;
    _badgeView.frame = NSMakeRect(NSMinX(card) + pad, badgeTopY, 40.0, 40.0);
    _headingField.frame = NSMakeRect(NSMinX(card) + pad + 54.0, badgeTopY + 6.0, contentW - 54.0, 30.0);
    _detailField.frame = NSMakeRect(NSMinX(card) + pad, NSMinY(card) + 86.0, contentW, badgeTopY - (NSMinY(card) + 94.0));
    _leaveButton.frame = NSMakeRect(NSMaxX(card) - pad - 108.0, NSMinY(card) + 22.0, 108.0, 34.0);
}

- (NSView*)hitTest:(NSPoint)point {
    NSPoint local = [self convertPoint:point fromView:self.superview];
    if (NSPointInRect(local, _leaveButton.frame)) {
        return _leaveButton;
    }
    return self;
}

- (void)drawRect:(NSRect)dirtyRect {
    (void)dirtyRect;
    [plColorTitle() setFill];
    NSRectFill(self.bounds);

    NSRect card = [self cardRect];
    NSBezierPath* cardPath = [NSBezierPath bezierPathWithRoundedRect:card xRadius:24.0 yRadius:24.0];
    [plColorCard(1.0) setFill];
    [cardPath fill];
    cardPath.lineWidth = 1.0;
    [plColorBorder() setStroke];
    [cardPath stroke];

    if (!_hasFailure) {
        CGFloat pad = 26.0;
        NSRect track = NSMakeRect(NSMinX(card) + pad, NSMinY(card) + 70.0, NSWidth(card) - pad * 2.0, 4.0);
        NSBezierPath* trackPath = [NSBezierPath bezierPathWithRoundedRect:track xRadius:2.0 yRadius:2.0];
        [plColorPillHover() setFill];
        [trackPath fill];

        CGFloat indW = std::max<CGFloat>(48.0, NSWidth(track) * 0.28);
        CGFloat wave = 0.5 - 0.5 * std::cos(_progressPhase * 2.0 * M_PI);
        CGFloat indX = NSMinX(track) + (NSWidth(track) - indW) * wave;
        NSRect ind = NSMakeRect(indX, NSMinY(track), indW, 4.0);
        NSBezierPath* indPath = [NSBezierPath bezierPathWithRoundedRect:ind xRadius:2.0 yRadius:2.0];
        [plColorEmerald() setFill];
        [indPath fill];
    }
}

@end

// ============================================================================
// Pass-Through Root Chrome Overlay View (sits inside SDL NSWindow.contentView)
// ============================================================================
@interface PiuLinkChromeRootView : NSView
@property(nonatomic, retain) PiuLinkHeaderBarView* headerBar;
@property(nonatomic, retain) NSView* floatingCapsule;
@property(nonatomic, retain) PiuLinkLoadingCardView* loadingCard;
@end

@implementation PiuLinkChromeRootView
- (void)dealloc {
    [_headerBar release];
    [_floatingCapsule release];
    [_loadingCard release];
    [super dealloc];
}

- (NSView*)hitTest:(NSPoint)point {
    NSPoint local = [self convertPoint:point fromView:self.superview];
    if (_headerBar && !_headerBar.isHidden && NSPointInRect(local, _headerBar.frame)) {
        NSPoint inHeader = [_headerBar convertPoint:local fromView:self];
        for (NSView* sub in [_headerBar.subviews reverseObjectEnumerator]) {
            if (!sub.isHidden && [sub isKindOfClass:[PiuLinkCapsuleButton class]] &&
                NSPointInRect(inHeader, sub.frame)) {
                return sub;
            }
        }
        return _headerBar;
    }
    if (_floatingCapsule && !_floatingCapsule.isHidden && _floatingCapsule.alphaValue > 0.15 &&
        NSPointInRect(local, _floatingCapsule.frame)) {
        NSPoint inCap = [_floatingCapsule convertPoint:local fromView:self];
        for (NSView* sub in [_floatingCapsule.subviews reverseObjectEnumerator]) {
            if (!sub.isHidden && [sub isKindOfClass:[PiuLinkCapsuleButton class]] &&
                NSPointInRect(inCap, sub.frame)) {
                return sub;
            }
        }
        return _floatingCapsule;
    }
    if (_loadingCard && !_loadingCard.isHidden && NSPointInRect(local, _loadingCard.frame)) {
        NSPoint inCard = [_loadingCard convertPoint:local fromView:self];
        if (_loadingCard.leaveButton && !_loadingCard.leaveButton.isHidden &&
            NSPointInRect(inCard, _loadingCard.leaveButton.frame)) {
            return _loadingCard.leaveButton;
        }
        return _loadingCard;
    }
    // Pass 100% of clicks & motion in the video area straight through to SDL!
    return nil;
}
@end

// ============================================================================
// Main Unified Native Stream Controller
// ============================================================================
@interface PiuLinkMacStreamBarController : NSObject <NSMenuDelegate>
@property(nonatomic, retain) NSWindow* preConnectWindow;
@property(nonatomic, retain) PiuLinkHeaderBarView* preHeaderBar;
@property(nonatomic, assign) PiuLinkCapsuleButton* preHeaderCancelBtn;
@property(nonatomic, retain) NSTextField* preHostLabel;
@property(nonatomic, retain) PiuLinkLoadingCardView* preLoadingCard;
@property(nonatomic, retain) NSTimer* preAnimTimer;
@property(nonatomic, assign) BOOL hasSavedPreFrame;
@property(nonatomic, assign) NSRect savedPreFrame;

@property(nonatomic, retain) id localMouseMonitor;
@property(nonatomic, assign) PiuLinkCapsuleButton* activePressedButton;

@property(nonatomic, assign) NSWindow* attachedWindow;
@property(nonatomic, retain) PiuLinkChromeRootView* chromeRoot;
@property(nonatomic, retain) NSTextField* headerHostField;
@property(nonatomic, retain) NSTextField* headerSpecBadge;
@property(nonatomic, retain) PiuLinkCapsuleButton* headerHudBtn;
@property(nonatomic, retain) PiuLinkCapsuleButton* headerCompactBtn;
@property(nonatomic, retain) PiuLinkCapsuleButton* headerFullscreenBtn;
@property(nonatomic, retain) PiuLinkCapsuleButton* headerMenuBtn;
@property(nonatomic, retain) PiuLinkCapsuleButton* headerDiscBtn;

@property(nonatomic, retain) PiuLinkCapsuleButton* floatHudBtn;
@property(nonatomic, retain) PiuLinkCapsuleButton* floatExitModeBtn;
@property(nonatomic, retain) PiuLinkCapsuleButton* floatMenuBtn;
@property(nonatomic, retain) PiuLinkCapsuleButton* floatDiscBtn;

@property(nonatomic, retain) NSView* hudCard;
@property(nonatomic, retain) NSTextField* hudLine1;
@property(nonatomic, retain) NSTextField* hudLine2;
@property(nonatomic, retain) NSTextField* hudLine3;
@property(nonatomic, retain) NSTextField* hudLine4;

@property(nonatomic, retain) NSView* micPill;
@property(nonatomic, retain) NSTextField* micLabel;

@property(nonatomic, assign) BOOL hasSavedStreamFrame;
@property(nonatomic, assign) NSRect savedStreamFrame;
@property(nonatomic, assign) NSWindowLevel savedStreamLevel;
@property(nonatomic, assign) BOOL appliedCompactState;
@property(nonatomic, assign) BOOL menuCurrentlyOpen;
@property(nonatomic, assign) CFAbsoluteTime capsuleRevealUntil;

+ (instancetype)shared;
- (void)openPreConnectWindowForHost:(NSString*)host app:(NSString*)app prefs:(StreamingPreferences*)prefs;
- (void)updateConnectStageHeading:(NSString*)heading detail:(NSString*)detail isFailure:(BOOL)failure;
- (void)attachToSdlWindow:(SDL_Window*)sdlWindow;
- (void)detachFromSdlWindow;
- (void)pumpMainThreadForSdlWindow:(SDL_Window*)sdlWindow;
- (void)noteMouseActivityAtX:(int)mx y:(int)my inSdlWindow:(SDL_Window*)sdlWindow;
- (void)applyCompactMode:(BOOL)compact;
- (void)applyFullscreenMode:(BOOL)fullscreen toggle:(BOOL)toggle;
- (void)performImmediateDisconnect;
@end

namespace {

NSTextField* makeMonoLabel(NSRect frame, CGFloat size, NSFontWeight weight, NSColor* color) {
    NSTextField* label = [NSTextField labelWithString:@""];
    label.frame = frame;
    label.textColor = color;
    label.font = [NSFont monospacedDigitSystemFontOfSize:size weight:weight];
    label.lineBreakMode = NSLineBreakByTruncatingTail;
    return label;
}

void positionTrafficLightsInHeader(NSWindow* win) {
    if (!win) return;
    if ((win.styleMask & NSWindowStyleMaskFullScreen) != 0) return;
    NSButton* closeBtn = [win standardWindowButton:NSWindowCloseButton];
    NSButton* minBtn = [win standardWindowButton:NSWindowMiniaturizeButton];
    NSButton* zoomBtn = [win standardWindowButton:NSWindowZoomButton];
    NSArray<NSButton*>* buttons = @[
        closeBtn ?: (NSButton*)[NSNull null],
        minBtn ?: (NSButton*)[NSNull null],
        zoomBtn ?: (NSButton*)[NSNull null],
    ];
    CGFloat x = 16.0;
    for (id item in buttons) {
        if (![item isKindOfClass:[NSButton class]]) continue;
        NSButton* b = (NSButton*)item;
        b.hidden = gCompactActive.load();
        if (b.superview) {
            CGFloat superH = NSHeight(b.superview.bounds);
            CGFloat btnH = NSHeight(b.frame);
            CGFloat y = b.superview.isFlipped
                ? std::floor((kHeaderHeightPt - btnH) * 0.5)
                : std::floor(superH - (kHeaderHeightPt + btnH) * 0.5);
            [b setFrameOrigin:NSMakePoint(x, y)];
        }
        x += 20.0;
    }
}

void applyCommandFromParent(NSString* cmd, id value) {
    if (!cmd) return;
    std::string c = cmd.UTF8String ? cmd.UTF8String : "";
    if (c == "disconnect") {
        dispatch_async(dispatch_get_main_queue(), ^{
            [[PiuLinkMacStreamBarController shared] performImmediateDisconnect];
        });
        return;
    }
    if (c == "set-bitrate" && [value isKindOfClass:[NSNumber class]]) {
        int kbps = [value intValue];
        if (kbps > 0) {
            {
                std::lock_guard<std::mutex> lock(gStateMutex);
                gUiState.autoBitrate = false;
                gUiState.bitrateKbps = kbps;
                syncRustStateLocked();
            }
            pl_client_stream_bitrate_request(kbps);
            piulinkSendPiuLinkControl(1, kbps);
            wakeCocoaEventLoop();
        }
    } else if (c == "set-auto-bitrate") {
        bool enable = [value isKindOfClass:[NSNumber class]] ? [value boolValue] : true;
        if (enable) {
            {
                std::lock_guard<std::mutex> lock(gStateMutex);
                gUiState.autoBitrate = true;
                syncRustStateLocked();
            }
            pl_client_stream_bitrate_request(0);
            piulinkSendPiuLinkControl(2, 2);
            wakeCocoaEventLoop();
        }
    } else if (c == "set-mute" && [value isKindOfClass:[NSNumber class]]) {
        bool muted = [value boolValue];
        {
            std::lock_guard<std::mutex> lock(gStateMutex);
            gUiState.muted = muted;
            syncRustStateLocked();
        }
        applyEngineAudioMute(muted);
        wakeCocoaEventLoop();
    } else if (c == "set-mic") {
        // This receiver has no capture or microphone uplink.
        return;
    } else if (c == "set-hud" && [value isKindOfClass:[NSNumber class]]) {
        {
            std::lock_guard<std::mutex> lock(gStateMutex);
            gUiState.hud = [value boolValue];
            syncRustStateLocked();
        }
        wakeCocoaEventLoop();
    } else if (c == "set-cursor" && [value isKindOfClass:[NSNumber class]]) {
        bool showLocal = [value boolValue];
        {
            std::lock_guard<std::mutex> lock(gStateMutex);
            gUiState.localCursor = showLocal;
            syncRustStateLocked();
        }
        applyEngineLocalCursor(showLocal);
        wakeCocoaEventLoop();
    } else if (c == "set-compact" && [value isKindOfClass:[NSNumber class]]) {
        bool compact = [value boolValue];
        {
            std::lock_guard<std::mutex> lock(gStateMutex);
            gUiState.compact = compact;
            syncRustStateLocked();
        }
        [[PiuLinkMacStreamBarController shared] applyCompactMode:compact];
        wakeCocoaEventLoop();
    } else if (c == "set-fullscreen" && [value isKindOfClass:[NSNumber class]]) {
        bool fs = [value boolValue];
        {
            std::lock_guard<std::mutex> lock(gStateMutex);
            gUiState.fullscreen = fs;
            syncRustStateLocked();
        }
        [[PiuLinkMacStreamBarController shared] applyFullscreenMode:fs toggle:NO];
        wakeCocoaEventLoop();
    }
}

void handleIncomingJsonLine(NSData* lineData) {
    if (!lineData || lineData.length == 0) return;
    @autoreleasepool {
        NSError* error = nil;
        id obj = [NSJSONSerialization JSONObjectWithData:lineData options:0 error:&error];
        if (![obj isKindOfClass:[NSDictionary class]] || error) return;
        NSDictionary* dict = static_cast<NSDictionary*>(obj);
        NSString* type = dict[@"type"];
        if (![type isKindOfClass:[NSString class]]) return;

        if ([type isEqualToString:@"state"]) {
            bool compactChanged = false;
            bool compactValue = false;
            bool mutedValue = false;
            bool hasMuted = false;
            {
                std::lock_guard<std::mutex> lock(gStateMutex);
                if ([dict[@"muted"] isKindOfClass:[NSNumber class]]) {
                    mutedValue = [dict[@"muted"] boolValue];
                    hasMuted = true;
                    gUiState.muted = mutedValue;
                }
                gUiState.micAvailable = [dict[@"micAvailable"] boolValue];
                if ([dict[@"mic"] isKindOfClass:[NSString class]])
                    gUiState.mic = [dict[@"mic"] UTF8String];
                if ([dict[@"micDetail"] isKindOfClass:[NSString class]])
                    gUiState.micDetail = [dict[@"micDetail"] UTF8String];
                if ([dict[@"hud"] isKindOfClass:[NSNumber class]])
                    gUiState.hud = [dict[@"hud"] boolValue];
                if ([dict[@"localCursor"] isKindOfClass:[NSNumber class]])
                    gUiState.localCursor = [dict[@"localCursor"] boolValue];
                if ([dict[@"compact"] isKindOfClass:[NSNumber class]]) {
                    compactValue = [dict[@"compact"] boolValue];
                    compactChanged = (compactValue != gUiState.compact);
                    gUiState.compact = compactValue;
                }
                if ([dict[@"fullscreen"] isKindOfClass:[NSNumber class]])
                    gUiState.fullscreen = [dict[@"fullscreen"] boolValue];
                if ([dict[@"autoBitrate"] isKindOfClass:[NSNumber class]])
                    gUiState.autoBitrate = [dict[@"autoBitrate"] boolValue];
                if ([dict[@"bitrateKbps"] isKindOfClass:[NSNumber class]])
                    gUiState.bitrateKbps = [dict[@"bitrateKbps"] intValue];
                if ([dict[@"ceilingKbps"] isKindOfClass:[NSNumber class]])
                    gUiState.ceilingKbps = [dict[@"ceilingKbps"] intValue];
                if ([dict[@"bitrateStatus"] isKindOfClass:[NSString class]])
                    gUiState.bitrateStatus = [dict[@"bitrateStatus"] UTF8String];
                if ([dict[@"displayStatus"] isKindOfClass:[NSString class]])
                    gUiState.displayStatus = [dict[@"displayStatus"] UTF8String];
                syncRustStateLocked();
            }
            if (hasMuted) applyEngineAudioMute(mutedValue);
            if (compactChanged) {
                [[PiuLinkMacStreamBarController shared] applyCompactMode:compactValue];
            }
            wakeCocoaEventLoop();
        } else if ([type isEqualToString:@"displays"]) {
            {
                std::lock_guard<std::mutex> lock(gStateMutex);
                gUiState.displays.clear();
                gUiState.canCreateVirtual = [dict[@"canCreateVirtual"] boolValue];
                gUiState.canChangeMode = [dict[@"canChangeMode"] boolValue];
                NSArray* items = dict[@"items"];
                if ([items isKindOfClass:[NSArray class]]) {
                    for (id entry in items) {
                        if (![entry isKindOfClass:[NSDictionary class]]) continue;
                        NSDictionary* d = static_cast<NSDictionary*>(entry);
                        MacDisplayItem item;
                        if ([d[@"key"] isKindOfClass:[NSString class]]) item.key = [d[@"key"] UTF8String];
                        if ([d[@"name"] isKindOfClass:[NSString class]]) item.name = [d[@"name"] UTF8String];
                        if ([d[@"virtual"] isKindOfClass:[NSNumber class]]) item.isVirtual = [d[@"virtual"] boolValue];
                        if ([d[@"capture"] isKindOfClass:[NSNumber class]]) item.isCapture = [d[@"capture"] boolValue];
                        if ([d[@"active"] isKindOfClass:[NSNumber class]]) item.isActive = [d[@"active"] boolValue];
                        item.captureAllowed = [d[@"captureAllowed"] boolValue];
                        gUiState.displays.push_back(std::move(item));
                    }
                }
                gUiState.resolutions.clear();
                NSArray* res = dict[@"resolutions"];
                if ([res isKindOfClass:[NSArray class]]) {
                    for (id r in res) {
                        if ([r isKindOfClass:[NSString class]]) {
                            gUiState.resolutions.emplace_back([r UTF8String]);
                        }
                    }
                }
                gUiState.fpsList.clear();
                NSArray* fps = dict[@"fps"];
                if ([fps isKindOfClass:[NSArray class]]) {
                    for (id f in fps) {
                        if ([f isKindOfClass:[NSNumber class]]) {
                            gUiState.fpsList.push_back([f intValue]);
                        }
                    }
                }
                if ([dict[@"currentW"] isKindOfClass:[NSNumber class]] && [dict[@"currentW"] intValue] > 0)
                    gUiState.currentW = [dict[@"currentW"] intValue];
                if ([dict[@"currentH"] isKindOfClass:[NSNumber class]] && [dict[@"currentH"] intValue] > 0)
                    gUiState.currentH = [dict[@"currentH"] intValue];
                if ([dict[@"currentFps"] isKindOfClass:[NSNumber class]] && [dict[@"currentFps"] intValue] > 0)
                    gUiState.currentFps = [dict[@"currentFps"] intValue];
                syncRustStateLocked();
            }
            wakeCocoaEventLoop();
        } else if ([type isEqualToString:@"command"]) {
            applyCommandFromParent(dict[@"cmd"], dict[@"value"]);
        }
    }
}

void ipcLoop() {
    std::string path = resolveIpcPath();
    if (path.empty() || path.size() >= sizeof(sockaddr_un::sun_path)) return;

    while (gRunning.load()) {
        int fd = ::socket(AF_UNIX, SOCK_STREAM, 0);
        if (fd < 0) {
            std::this_thread::sleep_for(std::chrono::milliseconds(500));
            continue;
        }
        sockaddr_un addr = {};
        addr.sun_family = AF_UNIX;
        std::strncpy(addr.sun_path, path.c_str(), sizeof(addr.sun_path) - 1);
        int noSigPipe = 1;
        timeval writeTimeout = {0, 250000};
        if (::setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &noSigPipe, sizeof(noSigPipe)) != 0 ||
            ::setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &writeTimeout, sizeof(writeTimeout)) != 0 ||
            ::connect(fd, reinterpret_cast<sockaddr*>(&addr), sizeof(addr)) != 0) {
            ::close(fd);
            std::this_thread::sleep_for(std::chrono::milliseconds(350));
            continue;
        }

        {
            std::lock_guard<std::mutex> lock(gSocketMutex);
            gSocketFd = fd;
        }
        std::string buffer;
        char chunk[4096];
        while (gRunning.load()) {
            ssize_t n = ::recv(fd, chunk, sizeof(chunk), 0);
            if (n <= 0) {
                if (n < 0 && errno == EINTR) continue;
                break;
            }
            buffer.append(chunk, static_cast<size_t>(n));
            size_t pos = 0;
            while ((pos = buffer.find('\n')) != std::string::npos) {
                std::string line = buffer.substr(0, pos);
                buffer.erase(0, pos + 1);
                if (!line.empty()) {
                    @autoreleasepool {
                        NSData* data = [NSData dataWithBytes:line.data() length:line.size()];
                        handleIncomingJsonLine(data);
                    }
                }
            }
        }
        {
            std::lock_guard<std::mutex> lock(gSocketMutex);
            gSocketFd = -1;
            ::close(fd);
        }
    }
}

} // namespace

@implementation PiuLinkMacStreamBarController

+ (instancetype)shared {
    static PiuLinkMacStreamBarController* instance = nil;
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        instance = [[PiuLinkMacStreamBarController alloc] init];
    });
    return instance;
}

// ============================================================================
// Pre-Connect Native Matte Window (Replaces Qt QML CliStartStreamSegue!)
// ============================================================================
- (void)openPreConnectWindowForHost:(NSString*)host app:(NSString*)app prefs:(StreamingPreferences*)prefs {
    if (isHeadlessLoopbackMode()) return;

    NSScreen* screen = [NSScreen mainScreen];
    NSRect vis = screen ? screen.visibleFrame : NSMakeRect(0, 0, 1440, 900);
    CGFloat reqW = prefs && prefs->width > 0 ? prefs->width : 1280.0;
    CGFloat reqH = prefs && prefs->height > 0 ? prefs->height : 720.0;
    CGFloat maxW = std::max<CGFloat>(760.0, NSWidth(vis) * 0.84);
    CGFloat maxH = std::max<CGFloat>(520.0, NSHeight(vis) * 0.82 - kHeaderHeightPt);
    CGFloat scale = std::min<CGFloat>(1.0, std::min(maxW / reqW, maxH / reqH));
    CGFloat winW = std::max<CGFloat>(760.0, std::round(reqW * scale));
    CGFloat winH = std::max<CGFloat>(500.0, std::round(reqH * scale) + kHeaderHeightPt);
    CGFloat winX = std::floor(NSMinX(vis) + (NSWidth(vis) - winW) * 0.5);
    CGFloat winY = std::floor(NSMinY(vis) + (NSHeight(vis) - winH) * 0.5);
    NSRect frame = NSMakeRect(winX, winY, winW, winH);
    self.savedPreFrame = frame;
    self.hasSavedPreFrame = YES;

    {
        std::lock_guard<std::mutex> lock(gStateMutex);
        gUiState.hostLabel = host.UTF8String ? host.UTF8String : "远程桌面";
        gUiState.appLabel = app.UTF8String ? app.UTF8String : "Desktop";
        gUiState.hasFirstFrame = false;
        gUiState.failureDetail.clear();
        gUiState.waitHeading = "正在连接";
        gUiState.waitDetail = "正在查找远程主机并验证授权…";
        gUiState.currentW = prefs ? prefs->width : 1920;
        gUiState.currentH = prefs ? prefs->height : 1080;
        gUiState.currentFps = prefs ? prefs->fps : 60;
        gUiState.bitrateKbps = prefs ? prefs->bitrateKbps : 20000;
        gUiState.ceilingKbps = std::max(gUiState.bitrateKbps, 20000);
    }

    NSWindowStyleMask mask = NSWindowStyleMaskTitled | NSWindowStyleMaskClosable |
                             NSWindowStyleMaskMiniaturizable | NSWindowStyleMaskResizable |
                             NSWindowStyleMaskFullSizeContentView;
    NSWindow* win = [[[NSWindow alloc] initWithContentRect:frame
                                                 styleMask:mask
                                                   backing:NSBackingStoreBuffered
                                                     defer:NO] autorelease];
    win.appearance = [NSAppearance appearanceNamed:NSAppearanceNameDarkAqua];
    win.titlebarAppearsTransparent = YES;
    win.titleVisibility = NSWindowTitleHidden;
    win.backgroundColor = plColorTitle();
    win.minSize = NSMakeSize(640, 420);
    win.releasedWhenClosed = NO;

    NSView* root = [[[NSView alloc] initWithFrame:NSMakeRect(0, 0, winW, winH)] autorelease];
    root.wantsLayer = YES;
    root.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;

    PiuLinkLoadingCardView* card = [[[PiuLinkLoadingCardView alloc]
        initWithFrame:NSMakeRect(0, 0, winW, winH - kHeaderHeightPt)
               target:self
         cancelAction:@selector(onCancelPreConnect:)] autorelease];
    card.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    [card layoutCardSubviews];
    [root addSubview:card];

    PiuLinkHeaderBarView* header = [[[PiuLinkHeaderBarView alloc]
        initWithFrame:NSMakeRect(0, winH - kHeaderHeightPt, winW, kHeaderHeightPt)] autorelease];
    header.autoresizingMask = NSViewWidthSizable | NSViewMinYMargin;

    PiuLinkMonitorBadgeView* badge = [[[PiuLinkMonitorBadgeView alloc]
        initWithFrame:NSMakeRect(82, 12, 20, 20) radius:6.0] autorelease];
    [header addSubview:badge];

    NSTextField* brand = [NSTextField labelWithString:@"PiuLink"];
    brand.frame = NSMakeRect(108, 12, 60, 20);
    brand.font = [NSFont systemFontOfSize:13.5 weight:NSFontWeightSemibold];
    brand.textColor = plColorFg();
    [header addSubview:brand];

    NSString* subtitleStr = [NSString stringWithFormat:@"远程桌面 · %@", host ?: @""];
    NSTextField* sub = [NSTextField labelWithString:subtitleStr];
    sub.frame = NSMakeRect(172, 12, std::max<CGFloat>(160.0, winW - 310.0), 20);
    sub.autoresizingMask = NSViewWidthSizable;
    sub.font = [NSFont systemFontOfSize:12.5 weight:NSFontWeightRegular];
    sub.textColor = plColorMuted();
    sub.lineBreakMode = NSLineBreakByTruncatingTail;
    [header addSubview:sub];

    PiuLinkCapsuleButton* cancelHeaderBtn = [[[PiuLinkCapsuleButton alloc]
        initWithFrame:NSMakeRect(winW - 96, 8, 82, 28)
                title:@"取消连接"
                style:PiuLinkPillStyleDanger
            menuArrow:NO] autorelease];
    cancelHeaderBtn.autoresizingMask = NSViewMinXMargin;
    cancelHeaderBtn.target = self;
    cancelHeaderBtn.action = @selector(onCancelPreConnect:);
    [header addSubview:cancelHeaderBtn];

    [root addSubview:header];
    win.contentView = root;

    self.preConnectWindow = win;
    self.preHeaderBar = header;
    self.preHeaderCancelBtn = cancelHeaderBtn;
    self.preHostLabel = sub;
    self.preLoadingCard = card;
    [self installLocalMouseMonitorIfNeeded];

    [NSApp activateIgnoringOtherApps:YES];
    [win makeKeyAndOrderFront:nil];
    positionTrafficLightsInHeader(win);

    [self.preAnimTimer invalidate];
    NSTimer* timer = [NSTimer timerWithTimeInterval:0.04
                                             target:self
                                           selector:@selector(onPreAnimTick:)
                                           userInfo:nil
                                            repeats:YES];
    [[NSRunLoop mainRunLoop] addTimer:timer forMode:NSRunLoopCommonModes];
    self.preAnimTimer = timer;
}

- (void)onPreAnimTick:(NSTimer*)timer {
    (void)timer;
    CGFloat nextPhase = std::fmod((self.preLoadingCard ? self.preLoadingCard.progressPhase : 0.0) + 0.022, 1.0);
    if (self.preLoadingCard) {
        self.preLoadingCard.progressPhase = nextPhase;
        [self.preLoadingCard setNeedsDisplay:YES];
    }
    if (self.preConnectWindow) {
        positionTrafficLightsInHeader(self.preConnectWindow);
    }
    if (self.chromeRoot && self.chromeRoot.loadingCard && !self.chromeRoot.loadingCard.isHidden) {
        self.chromeRoot.loadingCard.progressPhase = nextPhase;
        [self.chromeRoot.loadingCard setNeedsDisplay:YES];
    }
}

- (void)closePreConnectWindow {
    if (self.preConnectWindow) {
        self.savedPreFrame = self.preConnectWindow.frame;
        self.hasSavedPreFrame = YES;
        [self.preConnectWindow orderOut:nil];
        [self.preConnectWindow close];
        self.preConnectWindow = nil;
        self.preHeaderBar = nil;
        self.preHeaderCancelBtn = nil;
        self.preHostLabel = nil;
        self.preLoadingCard = nil;
    }
}

- (void)updateConnectStageHeading:(NSString*)heading detail:(NSString*)detail isFailure:(BOOL)failure {
    {
        std::lock_guard<std::mutex> lock(gStateMutex);
        if (heading) gUiState.waitHeading = heading.UTF8String ?: "";
        if (detail) gUiState.waitDetail = detail.UTF8String ?: "";
        if (failure && detail) gUiState.failureDetail = detail.UTF8String ?: "连接中断";
    }
    dispatch_async(dispatch_get_main_queue(), ^{
        NSArray<PiuLinkLoadingCardView*>* cards = @[
            self.preLoadingCard ?: (id)[NSNull null],
            (self.chromeRoot && self.chromeRoot.loadingCard) ? self.chromeRoot.loadingCard : (id)[NSNull null],
        ];
        for (id obj in cards) {
            if (![obj isKindOfClass:[PiuLinkLoadingCardView class]]) continue;
            PiuLinkLoadingCardView* card = (PiuLinkLoadingCardView*)obj;
            if (heading) card.headingField.stringValue = heading;
            if (detail) card.detailField.stringValue = detail;
            card.hasFailure = failure;
            card.badgeView.isDangerDot = failure;
            [card.badgeView setNeedsDisplay:YES];
            card.leaveButton.titleText = failure ? @"关闭窗口" : @"取消连接";
            card.leaveButton.pillStyle = failure ? PiuLinkPillStylePrimary : PiuLinkPillStyleStandard;
            [card setNeedsDisplay:YES];
        }
    });
    wakeCocoaEventLoop();
}

- (void)onCancelPreConnect:(id)sender {
    (void)sender;
    pl_client_stream_controls_request_disconnect();
    sendActionJson("disconnect", nil);
    SDL_Event ev = {};
    ev.type = SDL_QUIT;
    SDL_PushEvent(&ev);
    [self closePreConnectWindow];
    QCoreApplication::exit(0);
}

// ============================================================================
// Attach Unified Native Chrome Directly Inside SDL_Window
// ============================================================================
- (void)buildChromeViewsWithSize:(NSSize)size {
    PiuLinkChromeRootView* root = [[[PiuLinkChromeRootView alloc]
        initWithFrame:NSMakeRect(0, 0, size.width, size.height)] autorelease];
    root.wantsLayer = YES;
    root.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;

    // 1. Waiting / First-Frame Loading Card inside stream window (prevents black flash)
    PiuLinkLoadingCardView* waitCard = [[[PiuLinkLoadingCardView alloc]
        initWithFrame:NSMakeRect(0, 0, size.width, std::max<CGFloat>(100.0, size.height - kHeaderHeightPt))
               target:self
         cancelAction:@selector(onDisconnect:)] autorelease];
    waitCard.headingField.stringValue = @"等待远端画面";
    waitCard.detailField.stringValue = @"已建立加密通道，正在接收首帧视频…";
    [waitCard layoutCardSubviews];
    root.loadingCard = waitCard;
    [root addSubview:waitCard];

    // 2. Matte Performance HUD Card (top-left of video viewport)
    NSView* hud = [[[NSView alloc] initWithFrame:NSMakeRect(12, 0, 326, 100)] autorelease];
    hud.wantsLayer = YES;
    hud.layer.backgroundColor = plColorCard(0.92).CGColor;
    hud.layer.cornerRadius = 14.0;
    hud.layer.borderWidth = 1.0;
    hud.layer.borderColor = plColorBorder().CGColor;
    hud.hidden = YES;

    self.hudLine1 = makeMonoLabel(NSMakeRect(14, 72, 298, 19), 12.5, NSFontWeightSemibold, plColorEmerald());
    self.hudLine2 = makeMonoLabel(NSMakeRect(14, 51, 298, 18), 11.5, NSFontWeightMedium, plColorFg());
    self.hudLine3 = makeMonoLabel(NSMakeRect(14, 30, 298, 18), 11.5, NSFontWeightRegular, plColorFg());
    self.hudLine4 = makeMonoLabel(NSMakeRect(14, 9, 298, 18), 11.0, NSFontWeightRegular, plColorMuted());
    [hud addSubview:self.hudLine1];
    [hud addSubview:self.hudLine2];
    [hud addSubview:self.hudLine3];
    [hud addSubview:self.hudLine4];
    self.hudCard = hud;
    [root addSubview:hud];

    // 3. Microphone Sharing Pill (bottom-right of video viewport)
    NSView* mic = [[[NSView alloc] initWithFrame:NSMakeRect(0, 14, 152, 28)] autorelease];
    mic.wantsLayer = YES;
    mic.layer.backgroundColor = plColorEmeraldPill().CGColor;
    mic.layer.cornerRadius = 14.0;
    mic.layer.borderWidth = 1.0;
    mic.layer.borderColor = plColorEmerald().CGColor;
    mic.hidden = YES;

    NSTextField* micText = [NSTextField labelWithString:@"● 麦克风正在共享"];
    micText.frame = NSMakeRect(8, 5, 136, 18);
    micText.alignment = NSTextAlignmentCenter;
    micText.font = [NSFont systemFontOfSize:11.5 weight:NSFontWeightSemibold];
    micText.textColor = plColorEmerald();
    [mic addSubview:micText];
    self.micPill = mic;
    self.micLabel = micText;
    [root addSubview:mic];

    // 4. Windowed 44pt Matte Header Bar (top of window)
    PiuLinkHeaderBarView* header = [[[PiuLinkHeaderBarView alloc]
        initWithFrame:NSMakeRect(0, size.height - kHeaderHeightPt, size.width, kHeaderHeightPt)] autorelease];

    PiuLinkMonitorBadgeView* badge = [[[PiuLinkMonitorBadgeView alloc]
        initWithFrame:NSMakeRect(82, 12, 20, 20) radius:6.0] autorelease];
    [header addSubview:badge];

    NSTextField* brand = [NSTextField labelWithString:@"PiuLink"];
    brand.frame = NSMakeRect(108, 12, 58, 20);
    brand.font = [NSFont systemFontOfSize:13.5 weight:NSFontWeightSemibold];
    brand.textColor = plColorFg();
    [header addSubview:brand];

    NSView* liveDot = [[[NSView alloc] initWithFrame:NSMakeRect(170, 19, 6, 6)] autorelease];
    liveDot.wantsLayer = YES;
    liveDot.layer.backgroundColor = plColorEmerald().CGColor;
    liveDot.layer.cornerRadius = 3.0;
    [header addSubview:liveDot];

    NSTextField* hostLabel = [NSTextField labelWithString:@"远程桌面"];
    hostLabel.frame = NSMakeRect(182, 12, 200, 20);
    hostLabel.font = [NSFont systemFontOfSize:12.5 weight:NSFontWeightRegular];
    hostLabel.textColor = plColorMuted();
    hostLabel.lineBreakMode = NSLineBreakByTruncatingTail;
    self.headerHostField = hostLabel;
    [header addSubview:hostLabel];

    NSTextField* specBadge = [NSTextField labelWithString:@""];
    specBadge.frame = NSMakeRect(360, 13, 150, 18);
    specBadge.font = [NSFont monospacedDigitSystemFontOfSize:11.0 weight:NSFontWeightMedium];
    specBadge.textColor = plColorMuted();
    self.headerSpecBadge = specBadge;
    [header addSubview:specBadge];

    self.headerHudBtn = [[[PiuLinkCapsuleButton alloc] initWithFrame:NSMakeRect(0, 8, 54, 28)
                                                               title:@"性能"
                                                               style:PiuLinkPillStyleStandard
                                                           menuArrow:NO] autorelease];
    self.headerHudBtn.target = self;
    self.headerHudBtn.action = @selector(onToggleHud:);
    [header addSubview:self.headerHudBtn];

    self.headerCompactBtn = [[[PiuLinkCapsuleButton alloc] initWithFrame:NSMakeRect(0, 8, 54, 28)
                                                                   title:@"小窗"
                                                                   style:PiuLinkPillStyleStandard
                                                               menuArrow:NO] autorelease];
    self.headerCompactBtn.target = self;
    self.headerCompactBtn.action = @selector(onToggleCompact:);
    [header addSubview:self.headerCompactBtn];

    self.headerFullscreenBtn = [[[PiuLinkCapsuleButton alloc] initWithFrame:NSMakeRect(0, 8, 54, 28)
                                                                      title:@"全屏"
                                                                      style:PiuLinkPillStyleStandard
                                                                  menuArrow:NO] autorelease];
    self.headerFullscreenBtn.target = self;
    self.headerFullscreenBtn.action = @selector(onToggleFullscreen:);
    [header addSubview:self.headerFullscreenBtn];

    self.headerMenuBtn = [[[PiuLinkCapsuleButton alloc] initWithFrame:NSMakeRect(0, 8, 98, 28)
                                                                title:@"串流控制"
                                                                style:PiuLinkPillStyleStandard
                                                            menuArrow:YES] autorelease];
    self.headerMenuBtn.target = self;
    self.headerMenuBtn.action = @selector(onOpenMenu:);
    [header addSubview:self.headerMenuBtn];

    self.headerDiscBtn = [[[PiuLinkCapsuleButton alloc] initWithFrame:NSMakeRect(0, 8, 78, 28)
                                                                title:@"断开连接"
                                                                style:PiuLinkPillStyleDanger
                                                            menuArrow:NO] autorelease];
    self.headerDiscBtn.target = self;
    self.headerDiscBtn.action = @selector(onDisconnect:);
    [header addSubview:self.headerDiscBtn];

    root.headerBar = header;
    [root addSubview:header];

    // 5. Fullscreen & Compact PiP Floating Capsule (top-center pill)
    NSView* cap = [[[NSView alloc] initWithFrame:NSMakeRect(0, 0, 386, 40)] autorelease];
    cap.wantsLayer = YES;
    cap.layer.backgroundColor = plColorCard(0.94).CGColor;
    cap.layer.cornerRadius = 20.0;
    cap.layer.borderWidth = 1.0;
    cap.layer.borderColor = plColorBorder().CGColor;
    cap.hidden = YES;

    NSView* capDot = [[[NSView alloc] initWithFrame:NSMakeRect(14, 17, 6, 6)] autorelease];
    capDot.wantsLayer = YES;
    capDot.layer.backgroundColor = plColorEmerald().CGColor;
    capDot.layer.cornerRadius = 3.0;
    [cap addSubview:capDot];

    NSTextField* capBrand = [NSTextField labelWithString:@"PiuLink"];
    capBrand.frame = NSMakeRect(25, 10, 54, 20);
    capBrand.font = [NSFont systemFontOfSize:12.5 weight:NSFontWeightSemibold];
    capBrand.textColor = plColorFg();
    [cap addSubview:capBrand];

    self.floatHudBtn = [[[PiuLinkCapsuleButton alloc] initWithFrame:NSMakeRect(82, 6, 50, 28)
                                                              title:@"性能"
                                                              style:PiuLinkPillStyleStandard
                                                          menuArrow:NO] autorelease];
    self.floatHudBtn.target = self;
    self.floatHudBtn.action = @selector(onToggleHud:);
    [cap addSubview:self.floatHudBtn];

    self.floatExitModeBtn = [[[PiuLinkCapsuleButton alloc] initWithFrame:NSMakeRect(138, 6, 72, 28)
                                                                   title:@"退出全屏"
                                                                   style:PiuLinkPillStyleStandard
                                                               menuArrow:NO] autorelease];
    self.floatExitModeBtn.target = self;
    self.floatExitModeBtn.action = @selector(onExitSpecialMode:);
    [cap addSubview:self.floatExitModeBtn];

    self.floatMenuBtn = [[[PiuLinkCapsuleButton alloc] initWithFrame:NSMakeRect(216, 6, 92, 28)
                                                               title:@"串流控制"
                                                               style:PiuLinkPillStyleStandard
                                                           menuArrow:YES] autorelease];
    self.floatMenuBtn.target = self;
    self.floatMenuBtn.action = @selector(onOpenMenu:);
    [cap addSubview:self.floatMenuBtn];

    self.floatDiscBtn = [[[PiuLinkCapsuleButton alloc] initWithFrame:NSMakeRect(314, 6, 64, 28)
                                                               title:@"断开"
                                                               style:PiuLinkPillStyleDanger
                                                           menuArrow:NO] autorelease];
    self.floatDiscBtn.target = self;
    self.floatDiscBtn.action = @selector(onDisconnect:);
    [cap addSubview:self.floatDiscBtn];

    root.floatingCapsule = cap;
    [root addSubview:cap];

    self.chromeRoot = root;
}

- (void)attachToSdlWindow:(SDL_Window*)sdlWindow {
    if (isHeadlessLoopbackMode() || !sdlWindow) return;
    gAttachedSdlWindow = sdlWindow;
    NSWindow* nsWin = cocoaWindowFromSdl(sdlWindow);
    if (!nsWin) return;

    self.attachedWindow = nsWin;
    self.appliedCompactState = NO;
    gCompactActive.store(false, std::memory_order_release);

    BOOL isFs = ((nsWin.styleMask & NSWindowStyleMaskFullScreen) != 0) ||
                ((SDL_GetWindowFlags(sdlWindow) & SDL_WINDOW_FULLSCREEN_DESKTOP) != 0);
    gFullscreenActive.store(isFs, std::memory_order_release);

    nsWin.appearance = [NSAppearance appearanceNamed:NSAppearanceNameDarkAqua];
    if (!isFs) {
        nsWin.styleMask |= NSWindowStyleMaskFullSizeContentView;
    }
    nsWin.titlebarAppearsTransparent = YES;
    nsWin.titleVisibility = NSWindowTitleHidden;
    nsWin.backgroundColor = plColorVideoMatte();
    nsWin.minSize = NSMakeSize(400, 225);

    if (self.hasSavedPreFrame && !isFs) {
        [nsWin setFrameOrigin:self.savedPreFrame.origin];
    }

    NSView* contentView = nsWin.contentView;
    contentView.wantsLayer = YES;
    [self buildChromeViewsWithSize:contentView.bounds.size];
    [contentView addSubview:self.chromeRoot positioned:NSWindowAbove relativeTo:nil];

    self.capsuleRevealUntil = CFAbsoluteTimeGetCurrent() + 5.0;
    [self installLocalMouseMonitorIfNeeded];
    [self layoutAndRefreshChrome];
    positionTrafficLightsInHeader(nsWin);

    [NSApp activateIgnoringOtherApps:YES];
    [nsWin makeKeyAndOrderFront:nil];

    // Seamless single-window transition: close pre-connect window now that stream window is live
    [self closePreConnectWindow];
    SDL_LogInfo(SDL_LOG_CATEGORY_APPLICATION, "PiuLink native AppKit chrome attached to stream window");
}

- (void)detachFromSdlWindow {
    gAttachedSdlWindow = nullptr;
    gCompactActive.store(false, std::memory_order_release);
    gFullscreenActive.store(false, std::memory_order_release);
    self.activePressedButton = nil;
    if (self.localMouseMonitor) {
        [NSEvent removeMonitor:self.localMouseMonitor];
        self.localMouseMonitor = nil;
    }
    [self.preAnimTimer invalidate];
    self.preAnimTimer = nil;
    [self closePreConnectWindow];
    if (self.chromeRoot) {
        [self.chromeRoot removeFromSuperview];
        self.chromeRoot = nil;
    }
    self.attachedWindow = nil;
    self.hasSavedStreamFrame = NO;
    self.appliedCompactState = NO;
}

- (void)layoutAndRefreshChrome {
    NSWindow* nsWin = self.attachedWindow;
    PiuLinkChromeRootView* root = self.chromeRoot;
    if (!nsWin || !root || !nsWin.contentView) return;

    NSView* contentView = nsWin.contentView;
    // Always keep chromeRoot above any recreated SDL_cocoametalview!
    if (contentView.subviews.lastObject != root) {
        [contentView addSubview:root positioned:NSWindowAbove relativeTo:nil];
    }
    root.frame = contentView.bounds;

    BOOL isFs = ((nsWin.styleMask & NSWindowStyleMaskFullScreen) != 0) ||
                (gAttachedSdlWindow && (SDL_GetWindowFlags(gAttachedSdlWindow) & SDL_WINDOW_FULLSCREEN_DESKTOP) != 0);
    BOOL isCompact = self.appliedCompactState;
    gFullscreenActive.store(isFs, std::memory_order_release);
    gCompactActive.store(isCompact, std::memory_order_release);

    {
        std::lock_guard<std::mutex> lock(gStateMutex);
        gUiState.fullscreen = isFs;
    }

    if (!isFs && (nsWin.styleMask & NSWindowStyleMaskFullSizeContentView) == 0) {
        nsWin.styleMask |= NSWindowStyleMaskFullSizeContentView;
        nsWin.titlebarAppearsTransparent = YES;
        nsWin.titleVisibility = NSWindowTitleHidden;
    }
    positionTrafficLightsInHeader(nsWin);

    MacStreamUiState ui;
    MacTelemetryState tel;
    {
        std::lock_guard<std::mutex> lock(gStateMutex);
        ui = gUiState;
        tel = gTelemetry;
    }

    CGFloat W = NSWidth(root.bounds);
    CGFloat H = NSHeight(root.bounds);
    BOOL showWindowedHeader = !isFs && !isCompact;

    // 1. Windowed 44pt Header Bar
    root.headerBar.hidden = !showWindowedHeader;
    if (showWindowedHeader) {
        root.headerBar.frame = NSMakeRect(0, H - kHeaderHeightPt, W, kHeaderHeightPt);

        CGFloat rightX = W - 12.0;
        auto placeRight = [&](PiuLinkCapsuleButton* btn, CGFloat bw, BOOL visible) {
            btn.hidden = !visible;
            if (visible) {
                rightX -= bw;
                btn.frame = NSMakeRect(rightX, 8.0, bw, 28.0);
                rightX -= 6.0;
            }
        };
        placeRight(self.headerDiscBtn, 78.0, YES);
        placeRight(self.headerMenuBtn, 98.0, YES);
        placeRight(self.headerFullscreenBtn, 54.0, W >= 560.0);
        placeRight(self.headerCompactBtn, 54.0, W >= 620.0);
        placeRight(self.headerHudBtn, 54.0, W >= 500.0);

        self.headerHudBtn.pillStyle = ui.hud ? PiuLinkPillStyleActiveEmerald : PiuLinkPillStyleStandard;
        self.headerCompactBtn.pillStyle = ui.compact ? PiuLinkPillStyleActiveEmerald : PiuLinkPillStyleStandard;

        NSString* hostTitle = [NSString stringWithFormat:@"远程桌面 · %@",
                               [NSString stringWithUTF8String:ui.hostLabel.c_str()] ?: @""];
        self.headerHostField.stringValue = hostTitle;

        NSString* specStr = (ui.currentW > 0 && ui.currentH > 0)
            ? [NSString stringWithFormat:@"%d×%d · %d FPS · %s",
               ui.currentW, ui.currentH, ui.currentFps > 0 ? ui.currentFps : 60, ui.codecName.c_str()]
            : @"";
        self.headerSpecBadge.stringValue = specStr;

        CGFloat maxLeftEnd = rightX - 10.0;
        CGFloat hostMaxW = std::max<CGFloat>(60.0, std::min<CGFloat>(210.0, maxLeftEnd - 182.0));
        self.headerHostField.hidden = (maxLeftEnd < 230.0);
        self.headerHostField.frame = NSMakeRect(182.0, 12.0, hostMaxW, 20.0);

        CGFloat specX = 182.0 + std::min<CGFloat>(hostMaxW, [hostTitle sizeWithAttributes:@{
            NSFontAttributeName: self.headerHostField.font
        }].width + 14.0);
        BOOL showSpec = (specStr.length > 0 && specX + 165.0 < maxLeftEnd);
        self.headerSpecBadge.hidden = !showSpec;
        if (showSpec) {
            self.headerSpecBadge.frame = NSMakeRect(specX, 13.0, maxLeftEnd - specX, 18.0);
        }
    }

    // 2. Fullscreen / Compact PiP Floating Capsule
    BOOL useFloatingCapsule = isFs || isCompact;
    root.floatingCapsule.hidden = !useFloatingCapsule;
    CGFloat topViewportObstacle = showWindowedHeader ? kHeaderHeightPt : 0.0;
    if (useFloatingCapsule) {
        NSScreen* scr = nsWin.screen ?: [NSScreen mainScreen];
        CGFloat notchInset = 10.0;
        if (isFs && scr) {
            CGFloat menuH = NSMaxY(scr.frame) - NSMaxY(scr.visibleFrame);
            if (menuH > 4.0) notchInset = std::max<CGFloat>(10.0, menuH + 6.0);
        }
        self.floatHudBtn.pillStyle = ui.hud ? PiuLinkPillStyleActiveEmerald : PiuLinkPillStyleStandard;
        self.floatExitModeBtn.titleText = isCompact ? @"还原窗口" : @"退出全屏";

        CGFloat capW = 386.0;
        if (isCompact) {
            self.floatHudBtn.hidden = YES;
            self.floatExitModeBtn.frame = NSMakeRect(84, 6, 72, 28);
            self.floatMenuBtn.frame = NSMakeRect(162, 6, 90, 28);
            self.floatDiscBtn.frame = NSMakeRect(258, 6, 56, 28);
            capW = 322.0;
        } else {
            self.floatHudBtn.hidden = NO;
            self.floatHudBtn.frame = NSMakeRect(82, 6, 50, 28);
            self.floatExitModeBtn.frame = NSMakeRect(138, 6, 72, 28);
            self.floatMenuBtn.frame = NSMakeRect(216, 6, 92, 28);
            self.floatDiscBtn.frame = NSMakeRect(314, 6, 64, 28);
            capW = 386.0;
        }
        CGFloat capX = std::floor((W - capW) * 0.5);
        CGFloat capY = H - 40.0 - notchInset;
        root.floatingCapsule.frame = NSMakeRect(capX, capY, capW, 40.0);

        BOOL hoveredInside = NO;
        NSPoint mouseInWin = [nsWin mouseLocationOutsideOfEventStream];
        NSPoint mouseInRoot = [root convertPoint:mouseInWin fromView:nil];
        if (NSPointInRect(mouseInRoot, NSInsetRect(root.floatingCapsule.frame, -8.0, -8.0)) ||
            (mouseInRoot.y >= H - notchInset - 56.0 && mouseInRoot.y <= H)) {
            hoveredInside = YES;
            self.capsuleRevealUntil = CFAbsoluteTimeGetCurrent() + 3.2;
        }
        BOOL visibleNow = hoveredInside || self.menuCurrentlyOpen ||
                          (CFAbsoluteTimeGetCurrent() < self.capsuleRevealUntil);
        root.floatingCapsule.alphaValue = visibleNow ? 1.0 : 0.0;
        if (visibleNow) {
            topViewportObstacle = std::max<CGFloat>(topViewportObstacle, notchInset + 46.0);
        } else if (isFs) {
            topViewportObstacle = notchInset;
        }
    }

    // 3. Waiting / First-Frame Loading Card
    BOOL showWaiting = !ui.hasFirstFrame || !ui.failureDetail.empty();
    root.loadingCard.hidden = !showWaiting;
    if (showWaiting) {
        CGFloat videoAreaH = std::max<CGFloat>(120.0, H - (showWindowedHeader ? kHeaderHeightPt : 0.0));
        root.loadingCard.frame = NSMakeRect(0, 0, W, videoAreaH);
        [root.loadingCard layoutCardSubviews];
    } else if (self.preAnimTimer) {
        [self.preAnimTimer invalidate];
        self.preAnimTimer = nil;
    }

    // 4. Matte Performance HUD Card (auto-hidden in tiny Compact PiP window)
    BOOL showHud = ui.hud && !isCompact && !showWaiting && W >= 340.0 && H >= 160.0;
    self.hudCard.hidden = !showHud;
    if (showHud) {
        NSString* codec = [NSString stringWithUTF8String:ui.codecName.c_str()] ?: @"HEVC";
        self.hudLine1.stringValue = (ui.currentW > 0 && ui.currentH > 0)
            ? [NSString stringWithFormat:@"%d×%d · %d FPS · %@",
               ui.currentW, ui.currentH, ui.currentFps > 0 ? ui.currentFps : 60, codec]
            : [NSString stringWithFormat:@"PiuLink 实时性能 · %@", codec];
        self.hudLine2.stringValue = [NSString stringWithFormat:@"接收 %.1f FPS · 渲染 %.1f FPS",
                                     tel.fps, tel.renderedFps];
        self.hudLine3.stringValue = [NSString stringWithFormat:@"实时 %.1f Mb/s · 丢包 %.1f%% · RTT %.1f ms",
                                     tel.receivedMbps, tel.lossPercent, tel.rttMs];
        self.hudLine4.stringValue = [NSString stringWithFormat:@"主机 %.1f ms · 解码 %.1f ms · 渲染 %.1f ms",
                                     tel.hostMs, tel.decodeMs, tel.renderMs];

        CGFloat hudY = H - topViewportObstacle - 12.0 - NSHeight(self.hudCard.frame);
        self.hudCard.frame = NSMakeRect(12.0, std::max<CGFloat>(12.0, hudY), 326.0, 100.0);
    }

    // 5. Microphone Sharing Pill
    BOOL showMic = !ui.mic.empty() && ui.mic != "off";
    self.micPill.hidden = !showMic;
    if (showMic) {
        NSString* micText = @"● 麦克风正在共享";
        if (ui.mic == "starting") micText = @"● 正在开启麦克风…";
        else if (ui.mic == "stopping") micText = @"● 正在停止麦克风…";
        else if (ui.mic == "failed") micText = @"● 麦克风共享失败";
        self.micLabel.stringValue = micText;
        self.micPill.frame = NSMakeRect(W - 152.0 - 14.0, 14.0, 152.0, 28.0);
    }
}

- (void)pumpMainThreadForSdlWindow:(SDL_Window*)sdlWindow {
    if (isHeadlessLoopbackMode()) return;
    if (sdlWindow && (!self.attachedWindow || gAttachedSdlWindow != sdlWindow)) {
        [self attachToSdlWindow:sdlWindow];
        return;
    }
    if (!self.chromeRoot) return;

    static CFAbsoluteTime lastPeriodicTick = 0;
    CFAbsoluteTime now = CFAbsoluteTimeGetCurrent();
    bool dirty = gUiDirty.exchange(false, std::memory_order_acq_rel);
    if (dirty || (now - lastPeriodicTick) >= 0.15) {
        lastPeriodicTick = now;
        [self layoutAndRefreshChrome];
    } else if (self.attachedWindow && self.attachedWindow.contentView &&
               self.attachedWindow.contentView.subviews.lastObject != self.chromeRoot) {
        [self.attachedWindow.contentView addSubview:self.chromeRoot positioned:NSWindowAbove relativeTo:nil];
    }
}

- (BOOL)isPointOnWindowStandardButtons:(NSPoint)winPt inWindow:(NSWindow*)win {
    if (!win || (win.styleMask & NSWindowStyleMaskFullScreen) != 0) return NO;
    const NSWindowButton kinds[3] = {NSWindowCloseButton, NSWindowMiniaturizeButton, NSWindowZoomButton};
    for (int i = 0; i < 3; ++i) {
        NSButton* b = [win standardWindowButton:kinds[i]];
        if (b && !b.isHidden && b.superview) {
            NSPoint pt = [b.superview convertPoint:winPt fromView:nil];
            if (NSPointInRect(pt, NSInsetRect(b.frame, -2.0, -2.0))) {
                return YES;
            }
        }
    }
    return NO;
}

- (NSArray<PiuLinkCapsuleButton*>*)visibleButtonsInWindow:(NSWindow*)win {
    NSMutableArray<PiuLinkCapsuleButton*>* list = [NSMutableArray arrayWithCapacity:8];
    auto addIfVisible = ^(PiuLinkCapsuleButton* btn) {
        if (btn && !btn.isHidden && btn.superview && !btn.superview.isHidden) {
            [list addObject:btn];
        }
    };
    if (win == self.preConnectWindow) {
        addIfVisible(self.preHeaderCancelBtn);
        if (self.preLoadingCard) addIfVisible(self.preLoadingCard.leaveButton);
    } else if (win == self.attachedWindow && self.chromeRoot) {
        if (self.chromeRoot.headerBar && !self.chromeRoot.headerBar.isHidden) {
            addIfVisible(self.headerDiscBtn);
            addIfVisible(self.headerMenuBtn);
            addIfVisible(self.headerFullscreenBtn);
            addIfVisible(self.headerCompactBtn);
            addIfVisible(self.headerHudBtn);
        }
        if (self.chromeRoot.floatingCapsule && !self.chromeRoot.floatingCapsule.isHidden &&
            self.chromeRoot.floatingCapsule.alphaValue > 0.15) {
            addIfVisible(self.floatDiscBtn);
            addIfVisible(self.floatMenuBtn);
            addIfVisible(self.floatExitModeBtn);
            addIfVisible(self.floatHudBtn);
        }
        if (self.chromeRoot.loadingCard && !self.chromeRoot.loadingCard.isHidden) {
            addIfVisible(self.chromeRoot.loadingCard.leaveButton);
        }
    }
    return list;
}

- (PiuLinkCapsuleButton*)capsuleButtonAtWindowPoint:(NSPoint)winPt inWindow:(NSWindow*)win {
    NSArray<PiuLinkCapsuleButton*>* buttons = [self visibleButtonsInWindow:win];
    for (PiuLinkCapsuleButton* btn in buttons) {
        NSPoint pt = [btn convertPoint:winPt fromView:nil];
        if (NSPointInRect(pt, btn.bounds)) {
            return btn;
        }
    }
    return nil;
}

- (void)installLocalMouseMonitorIfNeeded {
    if (self.localMouseMonitor || isHeadlessLoopbackMode()) return;
    NSEventMask mask = NSEventMaskLeftMouseDown | NSEventMaskLeftMouseUp |
                       NSEventMaskLeftMouseDragged | NSEventMaskMouseMoved;
    self.localMouseMonitor = [NSEvent addLocalMonitorForEventsMatchingMask:mask
                                                                   handler:^NSEvent*(NSEvent* event) {
        if (!event) return event;
        NSEventType type = event.type;

        if (type == NSEventTypeLeftMouseUp && self.activePressedButton != nil) {
            PiuLinkCapsuleButton* pressed = self.activePressedButton;
            self.activePressedButton = nil;
            [pressed mouseUp:event];
            return nil;
        }

        NSWindow* evWin = event.window;
        if (!evWin || (evWin != self.attachedWindow && evWin != self.preConnectWindow)) {
            if (type == NSEventTypeLeftMouseDragged && self.activePressedButton != nil) {
                return nil;
            }
            return event;
        }

        NSPoint winPt = event.locationInWindow;
        PiuLinkCapsuleButton* hitBtn = [self capsuleButtonAtWindowPoint:winPt inWindow:evWin];

        if (type == NSEventTypeMouseMoved || type == NSEventTypeLeftMouseDragged) {
            for (PiuLinkCapsuleButton* btn in [self visibleButtonsInWindow:evWin]) {
                BOOL shouldHover = (btn == hitBtn);
                if (btn.hovered != shouldHover) {
                    btn.hovered = shouldHover;
                    [btn setNeedsDisplay:YES];
                }
            }
            if (hitBtn != nil) {
                SDL_ShowCursor(SDL_ENABLE);
            } else if (evWin == self.attachedWindow && self.chromeRoot) {
                NSPoint ptInRoot = [self.chromeRoot convertPoint:winPt fromView:nil];
                if ((self.chromeRoot.headerBar && !self.chromeRoot.headerBar.isHidden &&
                     NSPointInRect(ptInRoot, self.chromeRoot.headerBar.frame)) ||
                    (self.chromeRoot.floatingCapsule && !self.chromeRoot.floatingCapsule.isHidden &&
                     self.chromeRoot.floatingCapsule.alphaValue > 0.15 &&
                     NSPointInRect(ptInRoot, self.chromeRoot.floatingCapsule.frame))) {
                    SDL_ShowCursor(SDL_ENABLE);
                }
            }
            if (type == NSEventTypeLeftMouseDragged && self.activePressedButton != nil) {
                return nil;
            }
            return event;
        }

        if (type == NSEventTypeLeftMouseDown) {
            if ([self isPointOnWindowStandardButtons:winPt inWindow:evWin]) {
                return event;
            }
            if (hitBtn != nil) {
                SDL_ShowCursor(SDL_ENABLE);
                if (hitBtn.showsMenuArrow) {
                    self.activePressedButton = nil;
                    [hitBtn mouseDown:event];
                } else {
                    self.activePressedButton = hitBtn;
                    [hitBtn mouseDown:event];
                }
                return nil;
            }
            if (evWin == self.attachedWindow && self.chromeRoot) {
                NSPoint ptInRoot = [self.chromeRoot convertPoint:winPt fromView:nil];
                if (self.chromeRoot.headerBar && !self.chromeRoot.headerBar.isHidden &&
                    NSPointInRect(ptInRoot, self.chromeRoot.headerBar.frame)) {
                    SDL_ShowCursor(SDL_ENABLE);
                    if (event.clickCount == 2) {
                        [evWin zoom:nil];
                    } else {
                        [evWin performWindowDragWithEvent:event];
                    }
                    return nil;
                }
                if (self.chromeRoot.floatingCapsule && !self.chromeRoot.floatingCapsule.isHidden &&
                    self.chromeRoot.floatingCapsule.alphaValue > 0.15 &&
                    NSPointInRect(ptInRoot, self.chromeRoot.floatingCapsule.frame)) {
                    SDL_ShowCursor(SDL_ENABLE);
                    if (self.appliedCompactState) {
                        [evWin performWindowDragWithEvent:event];
                    }
                    return nil;
                }
            }
        }
        return event;
    }];
}

- (void)noteMouseActivityAtX:(int)mx y:(int)my inSdlWindow:(SDL_Window*)sdlWindow {
    (void)mx;
    if (isHeadlessLoopbackMode() || !self.chromeRoot) return;
    if (gFullscreenActive.load(std::memory_order_relaxed) || gCompactActive.load(std::memory_order_relaxed)) {
        if (my <= 72) {
            SDL_ShowCursor(SDL_ENABLE);
            self.capsuleRevealUntil = CFAbsoluteTimeGetCurrent() + 3.5;
            [self layoutAndRefreshChrome];
        }
    } else if (my <= kHeaderHeightPt + 4) {
        SDL_ShowCursor(SDL_ENABLE);
    }
    (void)sdlWindow;
}

// ============================================================================
// Window Mode Actions (Compact PiP, Fullscreen, Minimize, Controls Menu)
// ============================================================================
- (void)triggerVideoViewportRecalc {
    if (!gAttachedSdlWindow) return;
    int w = 0, h = 0;
    SDL_GetWindowSize(gAttachedSdlWindow, &w, &h);
    SDL_Event ev = {};
    ev.type = SDL_WINDOWEVENT;
    ev.window.windowID = SDL_GetWindowID(gAttachedSdlWindow);
    ev.window.event = SDL_WINDOWEVENT_SIZE_CHANGED;
    ev.window.data1 = w;
    ev.window.data2 = h;
    SDL_PushEvent(&ev);
}

- (void)applyCompactMode:(BOOL)compact {
    if (isHeadlessLoopbackMode()) return;
    dispatch_async(dispatch_get_main_queue(), ^{
        NSWindow* target = self.attachedWindow;
        if (!target || compact == self.appliedCompactState) return;
        if ((target.styleMask & NSWindowStyleMaskFullScreen) != 0 && compact) {
            [target toggleFullScreen:nil];
            return;
        }
        if (compact) {
            self.savedStreamFrame = target.frame;
            self.savedStreamLevel = target.level;
            self.hasSavedStreamFrame = YES;
            NSRect visible = target.screen ? target.screen.visibleFrame : [NSScreen mainScreen].visibleFrame;
            CGFloat w = 420.0;
            CGFloat videoH = std::max<CGFloat>(180.0, self.savedStreamFrame.size.height - kHeaderHeightPt);
            CGFloat aspect = (self.savedStreamFrame.size.width > 0)
                ? (videoH / self.savedStreamFrame.size.width)
                : (9.0 / 16.0);
            CGFloat h = std::round(std::max<CGFloat>(210.0, std::min<CGFloat>(340.0, w * aspect)));
            NSRect pipFrame = NSMakeRect(NSMaxX(visible) - w - 20.0, NSMinY(visible) + 20.0, w, h);
            self.appliedCompactState = YES;
            gCompactActive.store(true, std::memory_order_release);
            self.capsuleRevealUntil = CFAbsoluteTimeGetCurrent() + 4.5;
            target.level = NSFloatingWindowLevel;
            [target setFrame:pipFrame display:YES animate:YES];
        } else {
            self.appliedCompactState = NO;
            gCompactActive.store(false, std::memory_order_release);
            if (self.hasSavedStreamFrame) {
                target.level = self.savedStreamLevel;
                [target setFrame:self.savedStreamFrame display:YES animate:YES];
            } else {
                target.level = NSNormalWindowLevel;
            }
        }
        [self layoutAndRefreshChrome];
        [self triggerVideoViewportRecalc];
    });
}

- (void)applyFullscreenMode:(BOOL)fullscreen toggle:(BOOL)toggle {
    if (isHeadlessLoopbackMode()) return;
    dispatch_async(dispatch_get_main_queue(), ^{
        NSWindow* target = self.attachedWindow;
        if (!target) return;
        if (self.appliedCompactState) {
            [self applyCompactMode:NO];
        }
        BOOL isFs = (target.styleMask & NSWindowStyleMaskFullScreen) != 0;
        if (toggle || isFs != fullscreen) {
            self.capsuleRevealUntil = CFAbsoluteTimeGetCurrent() + 5.0;
            [target toggleFullScreen:nil];
        }
    });
}

- (void)onExitSpecialMode:(id)sender {
    (void)sender;
    if (self.appliedCompactState) {
        [self onToggleCompact:nil];
    } else {
        [self onToggleFullscreen:nil];
    }
}

- (void)performImmediateDisconnect {
    self.activePressedButton = nil;
    if (self.attachedWindow) {
        [self.attachedWindow orderOut:nil];
    }
    [self closePreConnectWindow];
    pl_client_stream_controls_request_disconnect();
    SDL_Event ev = {};
    ev.type = SDL_QUIT;
    SDL_PushEvent(&ev);
    wakeCocoaEventLoop();
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(1.5 * NSEC_PER_SEC)),
                   dispatch_get_main_queue(), ^{
        QCoreApplication::exit(0);
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(0.5 * NSEC_PER_SEC)),
                       dispatch_get_global_queue(DISPATCH_QUEUE_PRIORITY_DEFAULT, 0), ^{
            std::_Exit(0);
        });
    });
}

- (void)onDisconnect:(id)sender {
    (void)sender;
    sendActionJson("disconnect", nil);
    [self performImmediateDisconnect];
}

- (void)onSelectDisplay:(NSMenuItem*)item {
    NSString* key = item.representedObject;
    if ([key isKindOfClass:[NSString class]]) {
        sendActionJson("select-display", key);
    }
}

- (void)onCreateVirtualDisplay:(id)sender {
    (void)sender;
    sendActionJson("create-virtual", nil);
}

- (void)onSelectResolution:(NSMenuItem*)item {
    NSDictionary* mode = item.representedObject;
    if ([mode isKindOfClass:[NSDictionary class]]) {
        int w = [mode[@"width"] intValue];
        int h = [mode[@"height"] intValue];
        int fps = [mode[@"fps"] intValue];
        NSString* formatted = fps > 0
            ? [NSString stringWithFormat:@"%dx%d@%d", w, h, fps]
            : [NSString stringWithFormat:@"%dx%d", w, h];
        sendActionJson("select-mode", formatted);
    }
}

- (void)onSelectFps:(NSMenuItem*)item {
    NSNumber* fps = item.representedObject;
    if ([fps isKindOfClass:[NSNumber class]]) {
        int currentW = 1920;
        int currentH = 1080;
        {
            std::lock_guard<std::mutex> lock(gStateMutex);
            if (gUiState.currentW > 0) currentW = gUiState.currentW;
            if (gUiState.currentH > 0) currentH = gUiState.currentH;
        }
        NSString* formatted = [NSString stringWithFormat:@"%dx%d@%d", currentW, currentH, fps.intValue];
        sendActionJson("select-mode", formatted);
        wakeCocoaEventLoop();
    }
}

- (void)onRefreshDisplays:(id)sender {
    (void)sender;
    pl_client_stream_display_queue(-1);
    sendActionJson("refresh-displays", nil);
}

- (void)onSelectAutoBitrate:(id)sender {
    (void)sender;
    {
        std::lock_guard<std::mutex> lock(gStateMutex);
        gUiState.autoBitrate = true;
        syncRustStateLocked();
    }
    pl_client_stream_bitrate_request(0);
    piulinkSendPiuLinkControl(2, 2);
    sendActionJson("set-auto-bitrate", @YES);
    wakeCocoaEventLoop();
}

- (void)onSelectBitrate:(NSMenuItem*)item {
    NSNumber* kbps = item.representedObject;
    if (![kbps isKindOfClass:[NSNumber class]]) return;
    int rate = kbps.intValue;
    {
        std::lock_guard<std::mutex> lock(gStateMutex);
        gUiState.autoBitrate = false;
        gUiState.bitrateKbps = rate;
        syncRustStateLocked();
    }
    pl_client_stream_bitrate_request(rate);
    piulinkSendPiuLinkControl(1, rate);
    sendActionJson("set-bitrate", [NSString stringWithFormat:@"%d", rate]);
    wakeCocoaEventLoop();
}

- (void)onToggleMute:(id)sender {
    (void)sender;
    bool muted = false;
    {
        std::lock_guard<std::mutex> lock(gStateMutex);
        gUiState.muted = !gUiState.muted;
        muted = gUiState.muted;
        syncRustStateLocked();
    }
    applyEngineAudioMute(muted);
    sendActionJson("toggle-mute", nil);
    wakeCocoaEventLoop();
}

- (void)onToggleMic:(id)sender {
    (void)sender;
    sendActionJson("toggle-mic", nil);
}

- (void)onToggleHud:(id)sender {
    (void)sender;
    {
        std::lock_guard<std::mutex> lock(gStateMutex);
        gUiState.hud = !gUiState.hud;
        syncRustStateLocked();
    }
    [self layoutAndRefreshChrome];
    sendActionJson("toggle-hud", nil);
}

- (void)onToggleCursor:(id)sender {
    (void)sender;
    bool showLocal = false;
    {
        std::lock_guard<std::mutex> lock(gStateMutex);
        gUiState.localCursor = !gUiState.localCursor;
        showLocal = gUiState.localCursor;
        syncRustStateLocked();
    }
    applyEngineLocalCursor(showLocal);
    sendActionJson("toggle-cursor", nil);
}

- (void)onToggleCompact:(id)sender {
    (void)sender;
    bool nextCompact = false;
    {
        std::lock_guard<std::mutex> lock(gStateMutex);
        gUiState.compact = !gUiState.compact;
        nextCompact = gUiState.compact;
        syncRustStateLocked();
    }
    [self applyCompactMode:nextCompact];
    sendActionJson("toggle-compact", nil);
}

- (void)onToggleFullscreen:(id)sender {
    (void)sender;
    [self applyFullscreenMode:YES toggle:YES];
    sendActionJson("toggle-fullscreen", nil);
}

- (void)onMinimize:(id)sender {
    (void)sender;
    if (self.attachedWindow) {
        [self.attachedWindow miniaturize:nil];
    }
}

- (void)menuWillOpen:(NSMenu*)menu {
    (void)menu;
    self.menuCurrentlyOpen = YES;
}

- (void)menuDidClose:(NSMenu*)menu {
    (void)menu;
    self.menuCurrentlyOpen = NO;
    self.capsuleRevealUntil = CFAbsoluteTimeGetCurrent() + 2.5;
    wakeCocoaEventLoop();
}

- (void)onOpenMenu:(NSView*)anchorView {
    SDL_ShowCursor(SDL_ENABLE);
    MacStreamUiState snapshot;
    {
        std::lock_guard<std::mutex> lock(gStateMutex);
        snapshot = gUiState;
    }
    PlStreamBitrateState brState = {};
    pl_client_stream_bitrate_state(&brState);

    NSMenu* menu = [[[NSMenu alloc] initWithTitle:@"串流控制"] autorelease];
    menu.autoenablesItems = NO;
    menu.delegate = self;
    if (@available(macOS 10.14, *)) {
        menu.appearance = [NSAppearance appearanceNamed:NSAppearanceNameDarkAqua];
    }

    // Header info item
    NSString* infoStr = (snapshot.currentW > 0 && snapshot.currentH > 0)
        ? [NSString stringWithFormat:@"当前画面 · %d × %d · %d FPS (%s)",
           snapshot.currentW, snapshot.currentH,
           snapshot.currentFps > 0 ? snapshot.currentFps : 60,
           snapshot.codecName.c_str()]
        : @"PiuLink 串流控制";
    NSMenuItem* headerInfo = [[[NSMenuItem alloc] initWithTitle:infoStr action:nil keyEquivalent:@""] autorelease];
    headerInfo.enabled = NO;
    [menu addItem:headerInfo];
    [menu addItem:[NSMenuItem separatorItem]];

    // Display switcher submenu
    if (!snapshot.displays.empty() || snapshot.canCreateVirtual) {
        NSMenu* dispMenu = [[[NSMenu alloc] initWithTitle:@"切换显示器"] autorelease];
        dispMenu.autoenablesItems = NO;
        for (const auto& d : snapshot.displays) {
            NSString* label = [NSString stringWithUTF8String:d.name.c_str()] ?: @"显示器";
            if (d.isVirtual) label = [label stringByAppendingString:@" (虚拟屏)"];
            NSMenuItem* item = [[[NSMenuItem alloc] initWithTitle:label
                                                           action:@selector(onSelectDisplay:)
                                                    keyEquivalent:@""] autorelease];
            item.target = self;
            item.representedObject = [NSString stringWithUTF8String:d.key.c_str()];
            item.enabled = d.isActive && !d.isCapture && d.captureAllowed;
            if (d.isCapture) item.state = NSControlStateValueOn;
            [dispMenu addItem:item];
        }
        [dispMenu addItem:[NSMenuItem separatorItem]];
        NSMenuItem* createVirt = [[[NSMenuItem alloc] initWithTitle:@"创建虚拟扩展屏幕"
                                                             action:@selector(onCreateVirtualDisplay:)
                                                      keyEquivalent:@""] autorelease];
        createVirt.enabled = snapshot.canCreateVirtual;
        createVirt.target = self;
        [dispMenu addItem:createVirt];

        NSMenuItem* dispParent = [[[NSMenuItem alloc] initWithTitle:@"切换显示器" action:nil keyEquivalent:@""] autorelease];
        [menu addItem:dispParent];
        [menu setSubmenu:dispMenu forItem:dispParent];
    }

    // Resolution submenu
    std::vector<std::string> resOptions = snapshot.resolutions;
    if (resOptions.empty()) {
        resOptions = {"1280x720", "1920x1080", "2560x1440", "2560x1600", "3840x2160"};
    }
    {
        NSMenu* resMenu = [[[NSMenu alloc] initWithTitle:@"分辨率"] autorelease];
        resMenu.autoenablesItems = NO;
        for (const auto& res : resOptions) {
            int w = 0, h = 0;
            if (std::sscanf(res.c_str(), "%dx%d", &w, &h) == 2) {
                NSString* label = [NSString stringWithFormat:@"%d × %d", w, h];
                NSMenuItem* item = [[[NSMenuItem alloc] initWithTitle:label
                                                               action:@selector(onSelectResolution:)
                                                        keyEquivalent:@""] autorelease];
                item.target = self;
                item.representedObject = @{@"width": @(w), @"height": @(h), @"fps": @(snapshot.currentFps)};
                if (w == snapshot.currentW && h == snapshot.currentH) {
                    item.state = NSControlStateValueOn;
                }
                [resMenu addItem:item];
            }
        }
        NSMenuItem* resParent = [[[NSMenuItem alloc] initWithTitle:@"分辨率" action:nil keyEquivalent:@""] autorelease];
        resParent.enabled = snapshot.canChangeMode;
        [menu addItem:resParent];
        [menu setSubmenu:resMenu forItem:resParent];
    }

    // FPS submenu
    {
        NSMenu* fpsMenu = [[[NSMenu alloc] initWithTitle:@"帧率"] autorelease];
        fpsMenu.autoenablesItems = NO;
        std::vector<int> rates = snapshot.fpsList.empty()
            ? std::vector<int>{30, 60, 90, 120, 144, 165}
            : snapshot.fpsList;
        for (int rate : rates) {
            NSString* label = [NSString stringWithFormat:@"%d FPS", rate];
            NSMenuItem* item = [[[NSMenuItem alloc] initWithTitle:label
                                                           action:@selector(onSelectFps:)
                                                    keyEquivalent:@""] autorelease];
            item.target = self;
            item.representedObject = @(rate);
            if (rate == snapshot.currentFps) item.state = NSControlStateValueOn;
            [fpsMenu addItem:item];
        }
        NSMenuItem* fpsParent = [[[NSMenuItem alloc] initWithTitle:@"帧率" action:nil keyEquivalent:@""] autorelease];
        fpsParent.enabled = snapshot.canChangeMode;
        [menu addItem:fpsParent];
        [menu setSubmenu:fpsMenu forItem:fpsParent];
    }

    // Video bitrate submenu
    int ceiling = std::max(20000, snapshot.ceilingKbps > 0 ? snapshot.ceilingKbps : brState.ceiling_kbps);
    {
        NSMenu* brMenu = [[[NSMenu alloc] initWithTitle:@"视频码率"] autorelease];
        brMenu.autoenablesItems = NO;

        NSMenuItem* autoItem = [[[NSMenuItem alloc] initWithTitle:@"自动适应网络"
                                                           action:@selector(onSelectAutoBitrate:)
                                                    keyEquivalent:@""] autorelease];
        autoItem.target = self;
        if (snapshot.autoBitrate) autoItem.state = NSControlStateValueOn;
        [brMenu addItem:autoItem];
        [brMenu addItem:[NSMenuItem separatorItem]];

        const int presets[] = {5000, 10000, 15000, 20000, 35000, 50000, 80000, 100000};
        for (int preset : presets) {
            if (preset > std::max(ceiling, 100000)) continue;
            NSString* label = [NSString stringWithFormat:@"%d Mbps", preset / 1000];
            NSMenuItem* item = [[[NSMenuItem alloc] initWithTitle:label
                                                           action:@selector(onSelectBitrate:)
                                                    keyEquivalent:@""] autorelease];
            item.target = self;
            item.representedObject = @(preset);
            if (!snapshot.autoBitrate && snapshot.bitrateKbps == preset) {
                item.state = NSControlStateValueOn;
            }
            [brMenu addItem:item];
        }
        if (!snapshot.bitrateStatus.empty()) {
            [brMenu addItem:[NSMenuItem separatorItem]];
            NSMenuItem* brSt = [[[NSMenuItem alloc]
                initWithTitle:[NSString stringWithUTF8String:snapshot.bitrateStatus.c_str()]
                       action:nil
                keyEquivalent:@""] autorelease];
            brSt.enabled = NO;
            [brMenu addItem:brSt];
        }
        NSMenuItem* brParent = [[[NSMenuItem alloc] initWithTitle:@"视频码率" action:nil keyEquivalent:@""] autorelease];
        [menu addItem:brParent];
        [menu setSubmenu:brMenu forItem:brParent];
    }

    NSMenuItem* refreshItem = [[[NSMenuItem alloc] initWithTitle:@"刷新远端屏幕列表"
                                                          action:@selector(onRefreshDisplays:)
                                                   keyEquivalent:@""] autorelease];
    refreshItem.target = self;
    [menu addItem:refreshItem];

    [menu addItem:[NSMenuItem separatorItem]];

    BOOL isFs = self.attachedWindow
        ? ((self.attachedWindow.styleMask & NSWindowStyleMaskFullScreen) != 0)
        : snapshot.fullscreen;
    NSMenuItem* fsItem = [[[NSMenuItem alloc] initWithTitle:(isFs ? @"退出全屏" : @"进入全屏")
                                                     action:@selector(onToggleFullscreen:)
                                              keyEquivalent:@""] autorelease];
    fsItem.target = self;
    [menu addItem:fsItem];

    NSMenuItem* compactItem = [[[NSMenuItem alloc] initWithTitle:(snapshot.compact ? @"退出置顶小窗" : @"置顶小窗模式 (PiP)")
                                                          action:@selector(onToggleCompact:)
                                                   keyEquivalent:@""] autorelease];
    compactItem.target = self;
    compactItem.state = snapshot.compact ? NSControlStateValueOn : NSControlStateValueOff;
    [menu addItem:compactItem];

    NSMenuItem* minItem = [[[NSMenuItem alloc] initWithTitle:@"最小化窗口"
                                                      action:@selector(onMinimize:)
                                               keyEquivalent:@""] autorelease];
    minItem.target = self;
    [menu addItem:minItem];

    [menu addItem:[NSMenuItem separatorItem]];

    NSMenuItem* hudItem = [[[NSMenuItem alloc] initWithTitle:@"显示实时性能数据 (HUD)"
                                                      action:@selector(onToggleHud:)
                                               keyEquivalent:@""] autorelease];
    hudItem.target = self;
    hudItem.state = snapshot.hud ? NSControlStateValueOn : NSControlStateValueOff;
    [menu addItem:hudItem];

    NSMenuItem* muteItem = [[[NSMenuItem alloc] initWithTitle:@"静音远端声音"
                                                       action:@selector(onToggleMute:)
                                                keyEquivalent:@""] autorelease];
    muteItem.target = self;
    muteItem.state = snapshot.muted ? NSControlStateValueOn : NSControlStateValueOff;
    [menu addItem:muteItem];

    bool sharing = snapshot.mic == "starting" || snapshot.mic == "on";
    NSMenuItem* micItem = [[[NSMenuItem alloc] initWithTitle:(snapshot.micAvailable ? (sharing ? @"停止共享麦克风" : @"共享本机麦克风") : @"麦克风回传不可用")
                                                      action:(snapshot.micAvailable && snapshot.mic != "stopping" ? @selector(onToggleMic:) : NULL)
                                               keyEquivalent:@""] autorelease];
    micItem.target = self;
    [menu addItem:micItem];

    NSMenuItem* cursorItem = [[[NSMenuItem alloc] initWithTitle:@"显示本机鼠标指针"
                                                         action:@selector(onToggleCursor:)
                                                  keyEquivalent:@""] autorelease];
    cursorItem.target = self;
    cursorItem.state = snapshot.localCursor ? NSControlStateValueOn : NSControlStateValueOff;
    [menu addItem:cursorItem];

    [menu addItem:[NSMenuItem separatorItem]];

    NSMenuItem* discItem = [[[NSMenuItem alloc] initWithTitle:@"断开连接"
                                                       action:@selector(onDisconnect:)
                                                keyEquivalent:@""] autorelease];
    discItem.target = self;
    [menu addItem:discItem];

    NSView* view = [anchorView isKindOfClass:[NSView class]] ? anchorView : self.headerMenuBtn;
    if (view) {
        [menu popUpMenuPositioningItem:nil atLocation:NSMakePoint(0, -4) inView:view];
    }
}

@end

// ============================================================================
// Public C++ Entry Points Called by main.cpp, session.cpp, vt_metal.mm, mouse.cpp, ffmpeg.cpp
// ============================================================================

int piulinkMacHeaderHeightPoints() {
    return isHeadlessLoopbackMode() ? 0 : kHeaderHeightPt;
}

void piulinkMacPrepareInitialWindowGeometry(int& x, int& y, int& width, int& height, bool isFullscreen) {
    if (isHeadlessLoopbackMode() || isFullscreen) return;
    PiuLinkMacStreamBarController* ctrl = [PiuLinkMacStreamBarController shared];
    if (ctrl.preConnectWindow) {
        NSRect f = ctrl.preConnectWindow.frame;
        width = std::max(640, static_cast<int>(std::round(NSWidth(f))));
        height = std::max(420, static_cast<int>(std::round(NSHeight(f))));
        NSScreen* primary = [NSScreen screens].firstObject ?: [NSScreen mainScreen];
        if (primary) {
            CGFloat primaryH = NSHeight(primary.frame);
            x = static_cast<int>(std::round(NSMinX(f)));
            y = static_cast<int>(std::round(primaryH - NSMaxY(f)));
        }
        return;
    }
    height += kHeaderHeightPt;
}

void piulinkMacAttachStreamWindow(SDL_Window* window, const char* hostName, const char* appName,
                                  bool initialHud, bool initialFullscreen) {
    if (isHeadlessLoopbackMode()) return;
    {
        std::lock_guard<std::mutex> lock(gStateMutex);
        if (hostName && hostName[0] != '\0') gUiState.hostLabel = hostName;
        if (appName && appName[0] != '\0') gUiState.appLabel = appName;
        gUiState.hud = initialHud;
        gUiState.fullscreen = initialFullscreen;
        syncRustStateLocked();
    }
    [[PiuLinkMacStreamBarController shared] attachToSdlWindow:window];
}

void piulinkMacDetachStreamWindow() {
    if (isHeadlessLoopbackMode()) return;
    [[PiuLinkMacStreamBarController shared] detachFromSdlWindow];
}

void piulinkMacStreamPumpMainThread(SDL_Window* window) {
    if (isHeadlessLoopbackMode()) return;
    [[PiuLinkMacStreamBarController shared] pumpMainThreadForSdlWindow:window];
}

void piulinkMacNotifyMouseActivity(SDL_Window* window, int mouseX, int mouseY) {
    if (isHeadlessLoopbackMode()) return;
    [[PiuLinkMacStreamBarController shared] noteMouseActivityAtX:mouseX y:mouseY inSdlWindow:window];
}

void piulinkMacNotifyFirstFrame(int width, int height, int fps, const char* codecName) {
    bool wasFirst = false;
    bool showLocal = false;
    {
        std::lock_guard<std::mutex> lock(gStateMutex);
        wasFirst = !gUiState.hasFirstFrame;
        gUiState.hasFirstFrame = true;
        showLocal = gUiState.localCursor;
        gUiState.failureDetail.clear();
        if (width > 0) gUiState.currentW = width;
        if (height > 0) gUiState.currentH = height;
        if (fps > 0) gUiState.currentFps = fps;
        if (codecName && codecName[0] != '\0') gUiState.codecName = codecName;
    }
    if (wasFirst && qgetenv("PIULINK_REPORT_LIVE_STREAM_MODE") == "1") {
        std::fputs("PIULINK_FIRST_FRAME\n", stdout);
        std::fflush(stdout);
    }
    if (wasFirst && showLocal) {
        applyEngineLocalCursor(true);
    }
    wakeCocoaEventLoop();
}

int piulinkMacVideoTopInsetPoints(SDL_Window* window) {
    if (isHeadlessLoopbackMode() || !window) return 0;
    if (gFullscreenActive.load(std::memory_order_relaxed) ||
        gCompactActive.load(std::memory_order_relaxed) ||
        (SDL_GetWindowFlags(window) & SDL_WINDOW_FULLSCREEN_DESKTOP) != 0) {
        return 0;
    }
    return kHeaderHeightPt;
}

int piulinkMacVideoTopInsetPixels(SDL_Window* window, int drawableHeight) {
    int insetPt = piulinkMacVideoTopInsetPoints(window);
    if (insetPt <= 0 || drawableHeight <= 0) return 0;
    int winW = 0, winH = 0;
    SDL_GetWindowSize(window, &winW, &winH);
    if (winH <= 0) return insetPt;
    double scale = static_cast<double>(drawableHeight) / static_cast<double>(winH);
    int px = static_cast<int>(std::lround(insetPt * scale));
    return std::min(px, std::max(0, drawableHeight - 16));
}

void piulinkMacStreamBarStart() {
    if (gRunning.exchange(true)) return;
    SDL_LogInfo(SDL_LOG_CATEGORY_APPLICATION, "PiuLink native stream controller starting");
    pl_client_stream_display_reset();
    pl_client_stream_controls_reset();
    pl_client_stream_bitrate_reset(0, true, true, 0);
    if (!isHeadlessLoopbackMode()) {
        gIpcThread = std::thread(ipcLoop);
    }
    wakeCocoaEventLoop();
}

void piulinkMacStreamBarStop() {
    if (!gRunning.exchange(false)) return;
    {
        std::lock_guard<std::mutex> lock(gSocketMutex);
        if (gSocketFd >= 0) ::shutdown(gSocketFd, SHUT_RDWR);
    }
    if (gIpcThread.joinable()) {
        gIpcThread.join();
    }
}

void piulinkMacStreamBarSendTelemetry(double fps, double renderedFps, double receivedMbps,
                                      double lossPercent, double rttMs, double hostMs,
                                      double decodeMs, double renderMs, int targetKbps,
                                      bool autoBitrateActive, int bitrateAck) {
    {
        std::lock_guard<std::mutex> lock(gStateMutex);
        gTelemetry = {
            fps, renderedFps, receivedMbps, lossPercent, rttMs,
            hostMs, decodeMs, renderMs, targetKbps, autoBitrateActive, bitrateAck
        };
    }
    wakeCocoaEventLoop();

    @autoreleasepool {
        writeJsonLine(@{
            @"type": @"telemetry",
            @"fps": @(fps),
            @"renderedFps": @(renderedFps),
            @"receivedMbps": @(receivedMbps),
            @"lossPercent": @(lossPercent),
            @"rttMs": @(rttMs),
            @"hostMs": @(hostMs),
            @"decodeMs": @(decodeMs),
            @"renderMs": @(renderMs),
            @"targetKbps": @(targetKbps),
            @"autoBitrateActive": @(autoBitrateActive),
            @"bitrateAck": @(bitrateAck),
        });
    }
}

// Native AppKit Stream Launcher (completely bypasses QQmlApplicationEngine & QML windows!)
int piulinkMacRunNativeStreamCli(QGuiApplication& app, const QString& host,
                                 const QString& appName, StreamingPreferences* preferences) {
    @autoreleasepool {
        PiuLinkMacStreamBarController* ctrl = [PiuLinkMacStreamBarController shared];
        [ctrl openPreConnectWindowForHost:host.toNSString()
                                      app:appName.toNSString()
                                    prefs:preferences];
    }

    ComputerManager* manager = new ComputerManager(preferences);
    auto* launcher = new CliStartStream::Launcher(host, appName, preferences, &app);
    auto sessionFailed = std::make_shared<bool>(false);

    QObject::connect(launcher, &CliStartStream::Launcher::searchingComputer, &app, [host]() {
        NSString* detail = [NSString stringWithFormat:@"正在连接远程主机 %@…", host.toNSString()];
        [[PiuLinkMacStreamBarController shared] updateConnectStageHeading:@"正在连接"
                                                                   detail:detail
                                                                isFailure:NO];
    });

    QObject::connect(launcher, &CliStartStream::Launcher::searchingApp, &app, [appName]() {
        NSString* detail = [NSString stringWithFormat:@"已验证主机身份，正在准备「%@」…", appName.toNSString()];
        [[PiuLinkMacStreamBarController shared] updateConnectStageHeading:@"正在连接"
                                                                   detail:detail
                                                                isFailure:NO];
    });

    QObject::connect(launcher, &CliStartStream::Launcher::appQuitRequired, &app, [launcher, &app, appName](QString runningApp) {
        NSAlert* confirmation = [[NSAlert alloc] init];
        confirmation.messageText = @"切换远程应用？";
        confirmation.informativeText = [NSString stringWithFormat:@"切换到「%@」会退出主机上正在运行的「%@」。未保存的进度可能会丢失。", appName.toNSString(), runningApp.toNSString()];
        [confirmation addButtonWithTitle:@"保留当前应用"];
        [confirmation addButtonWithTitle:@"退出并切换"];
        if ([confirmation runModal] != NSAlertSecondButtonReturn) {
            app.exit(1);
            return;
        }
        NSString* detail = [NSString stringWithFormat:@"正在切换主机上的运行应用（%@）…", runningApp.toNSString()];
        [[PiuLinkMacStreamBarController shared] updateConnectStageHeading:@"正在切换会话"
                                                                   detail:detail
                                                                isFailure:NO];
        launcher->quitRunningApp();
    });

    QObject::connect(launcher, &CliStartStream::Launcher::failed, &app, [&app, sessionFailed](QString text) {
        *sessionFailed = true;
        [[PiuLinkMacStreamBarController shared] updateConnectStageHeading:@"连接未完成"
                                                                   detail:text.toNSString()
                                                                isFailure:YES];
        QTimer::singleShot(3200, &app, [&app]() {
            if (![PiuLinkMacStreamBarController shared].preConnectWindow) {
                app.exit(1);
            }
        });
    });

    QObject::connect(launcher, &CliStartStream::Launcher::sessionCreated, &app,
                     [&app, sessionFailed](QString, Session* session) {
        QObject::connect(session, &Session::readyForDeletion, session, &QObject::deleteLater);

        QObject::connect(session, &Session::stageStarting, &app, [](QString stage) {
            NSString* detail = [NSString stringWithFormat:@"正在协商串流通道（%@）…", stage.toNSString()];
            [[PiuLinkMacStreamBarController shared] updateConnectStageHeading:@"正在连接"
                                                                       detail:detail
                                                                    isFailure:NO];
        });

        QObject::connect(session, &Session::stageFailed, &app,
                         [sessionFailed](QString stage, int errCode, QString) {
            *sessionFailed = true;
            NSString* detail = [NSString stringWithFormat:@"建立串流通道失败：%@（错误码 %d）", stage.toNSString(), errCode];
            [[PiuLinkMacStreamBarController shared] updateConnectStageHeading:@"连接未完成"
                                                                       detail:detail
                                                                    isFailure:YES];
        });

        QObject::connect(session, &Session::displayLaunchError, &app, [sessionFailed](QString text) {
            *sessionFailed = true;
            [[PiuLinkMacStreamBarController shared] updateConnectStageHeading:@"连接未完成"
                                                                       detail:text.toNSString()
                                                                    isFailure:YES];
        });

        QObject::connect(session, &Session::connectionStarted, &app, []() {
            [[PiuLinkMacStreamBarController shared] updateConnectStageHeading:@"等待远端画面"
                                                                       detail:@"已连接到远端，正在接收首帧画面…"
                                                                    isFailure:NO];
        });

        QObject::connect(session, &Session::sessionFinished, &app,
                         [&app, sessionFailed](int) {
            if (*sessionFailed && [PiuLinkMacStreamBarController shared].preConnectWindow) {
                // Leave native error card visible until user clicks close
                return;
            }
            piulinkMacDetachStreamWindow();
            app.exit(*sessionFailed ? 1 : 0);
        }, Qt::QueuedConnection);

        QTimer::singleShot(0, session, [session]() {
            session->exec(nullptr);
        });
    });

    QTimer::singleShot(0, launcher, [launcher, manager]() {
        launcher->execute(manager);
    });

    int err = app.exec();
    QThreadPool::globalInstance()->waitForDone(30000);
    delete manager;
    return err;
}
