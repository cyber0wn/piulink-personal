// Local-preview bridge for CoreGraphics' undocumented virtual display API.
// The display exists only while this helper keeps its one native object alive.
#import <Foundation/Foundation.h>
#import <CoreGraphics/CoreGraphics.h>
#import <objc/runtime.h>
#include <errno.h>
#include <math.h>
#include <poll.h>
#include <signal.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

@protocol PreviewDescriptor
- (void)setQueue:(dispatch_queue_t)value;
- (void)setName:(NSString *)value;
- (void)setVendorID:(unsigned int)value;
- (void)setProductID:(unsigned int)value;
- (void)setSerialNum:(unsigned int)value;
- (void)setSerialNumber:(unsigned int)value;
- (void)setMaxPixelsWide:(unsigned int)value;
- (void)setMaxPixelsHigh:(unsigned int)value;
- (void)setSizeInMillimeters:(CGSize)value;
- (void)setWhitePoint:(CGPoint)value;
- (void)setRedPrimary:(CGPoint)value;
- (void)setGreenPrimary:(CGPoint)value;
- (void)setBluePrimary:(CGPoint)value;
@end

@protocol PreviewMode
- (instancetype)initWithWidth:(unsigned int)width height:(unsigned int)height refreshRate:(double)refresh;
@end

@protocol PreviewSettings
- (void)setHiDPI:(unsigned int)value;
- (void)setModes:(NSArray *)value;
@end

@protocol PreviewDisplay
- (instancetype)initWithDescriptor:(id<PreviewDescriptor>)descriptor;
- (BOOL)applySettings:(id<PreviewSettings>)settings;
- (CGDirectDisplayID)displayID;
@end

typedef struct {
    __unsafe_unretained Class display;
    __unsafe_unretained Class descriptor;
    __unsafe_unretained Class mode;
    __unsafe_unretained Class settings;
} PreviewClasses;

static BOOL available_methods(Class type, const SEL *methods, size_t count) {
    if (type == Nil) return NO;
    for (size_t i = 0; i < count; ++i) {
        if (class_getInstanceMethod(type, methods[i]) == NULL) return NO;
    }
    return YES;
}

static BOOL load_classes(PreviewClasses *classes) {
    *classes = (PreviewClasses) {
        objc_lookUpClass("CGVirtualDisplay"),
        objc_lookUpClass("CGVirtualDisplayDescriptor"),
        objc_lookUpClass("CGVirtualDisplayMode"),
        objc_lookUpClass("CGVirtualDisplaySettings"),
    };
    const SEL descriptor[] = {
        @selector(init), @selector(setQueue:), @selector(setName:),
        @selector(setVendorID:), @selector(setProductID:), @selector(setSerialNum:),
        @selector(setMaxPixelsWide:), @selector(setMaxPixelsHigh:), @selector(setSizeInMillimeters:),
        @selector(setWhitePoint:), @selector(setRedPrimary:), @selector(setGreenPrimary:), @selector(setBluePrimary:),
    };
    const SEL mode[] = {@selector(initWithWidth:height:refreshRate:)};
    const SEL settings[] = {@selector(init), @selector(setHiDPI:), @selector(setModes:)};
    const SEL display[] = {@selector(initWithDescriptor:), @selector(applySettings:), @selector(displayID)};
    return available_methods(classes->descriptor, descriptor, sizeof(descriptor) / sizeof(*descriptor))
        && available_methods(classes->mode, mode, sizeof(mode) / sizeof(*mode))
        && available_methods(classes->settings, settings, sizeof(settings) / sizeof(*settings))
        && available_methods(classes->display, display, sizeof(display) / sizeof(*display));
}

static BOOL boolean_value(id value, BOOL requested) {
    return value != nil && CFGetTypeID((__bridge CFTypeRef)value) == CFBooleanGetTypeID()
        && CFBooleanGetValue((__bridge CFBooleanRef)value) == requested;
}

static const char *desktop_unavailable_reason(void) {
    NSDictionary *session = CFBridgingRelease(CGSessionCopyCurrentDictionary());
    id on_console = session[(__bridge NSString *)kCGSessionOnConsoleKey];
    id login_done = session[(__bridge NSString *)kCGSessionLoginDoneKey];
    id user = session[(__bridge NSString *)kCGSessionUserIDKey];
    if (!boolean_value(on_console, YES) || !boolean_value(login_done, YES) ||
        ![user isKindOfClass:[NSNumber class]] || [user unsignedLongValue] != geteuid()) {
        return "desktop_unavailable";
    }
    id locked = session[@"CGSSessionScreenIsLocked"];
    if (boolean_value(locked, YES)) return "desktop_locked";
    if (locked != nil && !boolean_value(locked, NO)) return "desktop_unavailable";

    uint32_t active = 0;
    if (CGGetActiveDisplayList(0, NULL, &active) != kCGErrorSuccess) return "desktop_unavailable";
    // Some systems omit the lock marker while unlocked. When there is also
    // no drawable desktop, the process cannot safely assume it is unlocked.
    return locked != nil || active != 0 ? NULL : "desktop_unavailable";
}

static BOOL desktop_available(void) {
    return desktop_unavailable_reason() == NULL;
}

static BOOL parse_decimal(const char *text, unsigned limit, unsigned *output) {
    unsigned value = 0;
    if (*text == '\0') return NO;
    for (const unsigned char *p = (const unsigned char *)text; *p != '\0'; ++p) {
        if (*p < '0' || *p > '9') return NO;
        unsigned digit = *p - '0';
        if (digit > limit || value > (limit - digit) / 10) return NO;
        value = value * 10 + digit;
    }
    *output = value;
    return YES;
}

static BOOL host_pipe_open(void) {
    struct stat status;
    if (fstat(STDIN_FILENO, &status) != 0 || !S_ISFIFO(status.st_mode)) return NO;
    struct pollfd pipe = {.fd = STDIN_FILENO, .events = POLLIN};
    return poll(&pipe, 1, 0) >= 0 && (pipe.revents & (POLLHUP | POLLERR | POLLNVAL)) == 0;
}

typedef struct {
    unsigned width;
    unsigned height;
} Geometry;

enum { kModeCapacity = 8 };

static BOOL parse_geometry(const char *width, const char *height, const char *fps,
                           Geometry *geometry, unsigned *refresh) {
    return parse_decimal(width, 3840, &geometry->width) && geometry->width >= 320 && geometry->width % 2 == 0
        && parse_decimal(height, 2160, &geometry->height) && geometry->height >= 240 && geometry->height % 2 == 0
        && parse_decimal(fps, 120, refresh) && *refresh >= 24;
}

static BOOL same_geometry(Geometry first, Geometry second) {
    return first.width == second.width && first.height == second.height;
}

static BOOL same_aspect_ratio(Geometry first, Geometry second) {
    return (uint64_t)first.width * second.height == (uint64_t)second.width * first.height;
}

static size_t display_modes(Geometry initial, BOOL multi, Geometry modes[kModeCapacity]) {
    modes[0] = initial;
    if (!multi) return 1;
    static const Geometry choices[] = {
        {640, 360}, {960, 540}, {1280, 720}, {1600, 900}, {1920, 1080}, {2560, 1440}, {3840, 2160},
        {640, 400}, {1280, 800}, {1440, 900}, {1920, 1200}, {2560, 1600},
        {640, 480}, {800, 600}, {1024, 768}, {1440, 1080}, {1920, 1440},
    };
    size_t count = 1;
    for (size_t i = 0; i < sizeof(choices) / sizeof(*choices) && count < kModeCapacity; ++i) {
        if (!same_geometry(initial, choices[i]) && same_aspect_ratio(initial, choices[i])) {
            modes[count++] = choices[i];
        }
    }
    return count;
}

static id<PreviewDisplay> create_display(PreviewClasses classes, const Geometry *geometries,
                                        size_t count, unsigned fps) {
    id<PreviewDescriptor> descriptor = [[classes.descriptor alloc] init];
    if (descriptor == nil) return nil;
    [descriptor setQueue:dispatch_get_global_queue(QOS_CLASS_DEFAULT, 0)];
    [descriptor setName:@"PiuLink Virtual Display"];
    // Stable product identity plus a new serial for each owned display.
    [descriptor setVendorID:0x504c];
    [descriptor setProductID:1];
    unsigned serial = 1 + arc4random_uniform(UINT32_MAX - 1);
    [descriptor setSerialNum:serial];
    if (class_getInstanceMethod(classes.descriptor, @selector(setSerialNumber:)) != NULL) {
        [descriptor setSerialNumber:serial];
    }
    Geometry maximum = geometries[0];
    for (size_t i = 1; i < count; ++i) {
        if (geometries[i].width > maximum.width) maximum.width = geometries[i].width;
        if (geometries[i].height > maximum.height) maximum.height = geometries[i].height;
    }
    [descriptor setMaxPixelsWide:maximum.width];
    [descriptor setMaxPixelsHigh:maximum.height];
    [descriptor setSizeInMillimeters:CGSizeMake(geometries[0].width * 25.4 / 110.0,
                                                 geometries[0].height * 25.4 / 110.0)];
    [descriptor setWhitePoint:CGPointMake(0.3127, 0.3290)];
    [descriptor setRedPrimary:CGPointMake(0.6400, 0.3300)];
    [descriptor setGreenPrimary:CGPointMake(0.3000, 0.6000)];
    [descriptor setBluePrimary:CGPointMake(0.1500, 0.0600)];

    id<PreviewSettings> settings = [[classes.settings alloc] init];
    if (settings == nil) return nil;
    NSMutableArray *modes = [NSMutableArray arrayWithCapacity:count];
    for (size_t i = 0; i < count; ++i) {
        id<PreviewMode> mode = [(id<PreviewMode>)[classes.mode alloc] initWithWidth:geometries[i].width
                                                                         height:geometries[i].height refreshRate:fps];
        if (mode == nil) return nil;
        [modes addObject:mode];
    }
    [settings setHiDPI:0];
    [settings setModes:modes];
    if (!desktop_available() || !host_pipe_open()) return nil;
    id<PreviewDisplay> display = [(id<PreviewDisplay>)[classes.display alloc] initWithDescriptor:descriptor];
    if (display == nil || ![display applySettings:settings]) return nil;
    return display;
}

static int fail(const char *message) {
    fprintf(stderr, "PiuLink virtual display: %s\n", message);
    return 1;
}

static BOOL matches_mode(CGDisplayModeRef mode, Geometry geometry, unsigned fps) {
    return mode != NULL && CGDisplayModeIsUsableForDesktopGUI(mode)
        && CGDisplayModeGetWidth(mode) == geometry.width && CGDisplayModeGetHeight(mode) == geometry.height
        && CGDisplayModeGetPixelWidth(mode) == geometry.width && CGDisplayModeGetPixelHeight(mode) == geometry.height
        && fabs(CGDisplayModeGetRefreshRate(mode) - fps) <= 0.01;
}

static BOOL mode_id_matches(CFArrayRef modes, int32_t id, Geometry geometry, unsigned fps) {
    BOOL found = NO;
    for (CFIndex i = 0; i < CFArrayGetCount(modes); ++i) {
        CGDisplayModeRef entry = (CGDisplayModeRef)CFArrayGetValueAtIndex(modes, i);
        if (CGDisplayModeGetIODisplayModeID(entry) != id) continue;
        if (!matches_mode(entry, geometry, fps)) return NO;
        found = YES;
    }
    return found;
}

static BOOL verified_catalog(CGDirectDisplayID display, Geometry initial, unsigned fps) {
    if (!desktop_available() || !CGDisplayIsActive(display) || CGDisplayIsInMirrorSet(display)) return NO;
    CGDisplayModeRef current = CGDisplayCopyDisplayMode(display);
    if (current == NULL) return NO;
    BOOL matches = matches_mode(current, initial, fps);
    int32_t current_id = CGDisplayModeGetIODisplayModeID(current);
    CGDisplayModeRelease(current);
    if (!matches) return NO;

    CFArrayRef observed = CGDisplayCopyAllDisplayModes(display, NULL);
    if (observed == NULL) return NO;
    if (CFArrayGetCount(observed) > 128 || !mode_id_matches(observed, current_id, initial, fps)) {
        CFRelease(observed);
        return NO;
    }
    Geometry choices[kModeCapacity];
    size_t count = display_modes(initial, YES, choices);
    BOOL alternate = NO;
    for (CFIndex i = 0; i < CFArrayGetCount(observed) && !alternate; ++i) {
        CGDisplayModeRef candidate = (CGDisplayModeRef)CFArrayGetValueAtIndex(observed, i);
        int32_t candidate_id = CGDisplayModeGetIODisplayModeID(candidate);
        if (candidate_id == current_id) continue;
        for (size_t j = 1; j < count; ++j) {
            if (matches_mode(candidate, choices[j], fps) && mode_id_matches(observed, candidate_id, choices[j], fps)) {
                alternate = YES;
                break;
            }
        }
    }
    CFRelease(observed);
    return alternate;
}

static BOOL check_from_observer(CGDirectDisplayID display, Geometry initial, unsigned fps) {
    // The creating process can have a stale Quartz mode cache for its new
    // display. An independent process verifies the actual WindowServer modes.
    NSURL *executable = NSBundle.mainBundle.executableURL;
    if (executable == nil) return NO;
    NSTask *observer = [[NSTask alloc] init];
    observer.executableURL = executable;
    observer.arguments = @[@"--verify-multi", @(display).stringValue, @(initial.width).stringValue,
                           @(initial.height).stringValue, @(fps).stringValue];
    observer.standardInput = NSFileHandle.fileHandleWithNullDevice;
    observer.standardOutput = NSFileHandle.fileHandleWithNullDevice;
    observer.standardError = NSFileHandle.fileHandleWithNullDevice;
    if (![observer launchAndReturnError:NULL]) return NO;
    for (unsigned attempt = 0; attempt < 30; ++attempt) {
        if (!host_pipe_open() || !desktop_available()) break;
        if (!observer.running) return observer.terminationStatus == 0;
        const struct timespec delay = {.tv_sec = 0, .tv_nsec = 25000000};
        nanosleep(&delay, NULL);
    }
    if (observer.running) kill(observer.processIdentifier, SIGKILL);
    return NO;
}

static int hold_display(CGDirectDisplayID display, BOOL multi) {
    uint64_t inactive_since = 0;
    for (;;) {
        @autoreleasepool {
            struct pollfd pipe = {.fd = STDIN_FILENO, .events = POLLIN};
            int ready = poll(&pipe, 1, 100);
            if (ready < 0 && errno != EINTR) return fail("Host pipe failed.");
            if (ready > 0 && (pipe.revents & (POLLHUP | POLLERR | POLLNVAL)) != 0) return 0;
            if (ready > 0 && (pipe.revents & POLLIN) != 0) {
                char bytes[256];
                ssize_t count = read(STDIN_FILENO, bytes, sizeof(bytes));
                if (count == 0) return 0;
                if (count < 0 && errno != EINTR) return fail("Host pipe failed.");
            }
            if (!desktop_available() || (multi && CGDisplayIsInMirrorSet(display))) {
                return fail("The interactive desktop is no longer available.");
            }
            if (CGDisplayIsActive(display)) {
                inactive_since = 0;
            } else {
                uint64_t now = clock_gettime_nsec_np(CLOCK_MONOTONIC);
                if (inactive_since == 0) inactive_since = now;
                if (!multi || now - inactive_since >= 500000000) {
                    return fail("The virtual display is no longer active.");
                }
            }
        }
    }
}

static int run(int argc, const char **argv) {
    PreviewClasses classes;
    if (argc == 2 && strcmp(argv[1], "--check") == 0) {
        // The probe invokes no private methods and registers no display.
        const char *reason = desktop_unavailable_reason();
        if (reason == NULL && !load_classes(&classes)) reason = "virtual_display_unsupported";
        if (reason != NULL) printf("{\"available\":false,\"reason\":\"%s\"}\n", reason);
        else puts("{\"available\":true}");
        return 0;
    }
    Geometry initial;
    unsigned fps;
    if (argc == 6 && strcmp(argv[1], "--verify-multi") == 0) {
        unsigned display;
        if (!parse_decimal(argv[2], UINT32_MAX, &display) || display == 0 ||
            !parse_geometry(argv[3], argv[4], argv[5], &initial, &fps)) return 1;
        for (unsigned attempt = 0; attempt < 20 && desktop_available(); ++attempt) {
            if (verified_catalog(display, initial, fps)) return 0;
            const struct timespec delay = {.tv_sec = 0, .tv_nsec = 25000000};
            nanosleep(&delay, NULL);
        }
        return 1;
    }
    BOOL multi = argc == 5 && strcmp(argv[1], "--create-multi") == 0;
    if (argc != 5 || (!multi && strcmp(argv[1], "--create") != 0) ||
        !parse_geometry(argv[2], argv[3], argv[4], &initial, &fps)) {
        return fail("Usage: PiuLinkVirtualDisplay --check | --create WIDTH HEIGHT FPS | --create-multi WIDTH HEIGHT FPS");
    }
    Geometry geometries[kModeCapacity];
    size_t mode_count = display_modes(initial, multi, geometries);
    if (multi && mode_count < 2) return fail("No compatible alternate display mode.");
    if (!host_pipe_open()) return fail("A live Host stdin pipe is required.");
    if (!desktop_available() || !load_classes(&classes)) return fail("Virtual display preview is unavailable.");

    CGDirectDisplayID before[64];
    uint32_t count = 0;
    if (CGGetOnlineDisplayList(64, before, &count) != kCGErrorSuccess || count >= 64) {
        return fail("The existing display topology could not be read.");
    }
    __attribute__((objc_precise_lifetime))
    id<PreviewDisplay> display = create_display(classes, geometries, mode_count, fps);
    if (display == nil) return fail("The system rejected the virtual display.");
    CGDirectDisplayID id = [display displayID];
    if (id == 0) return fail("The system did not assign a display ID.");
    for (uint32_t i = 0; i < count; ++i) {
        if (before[i] == id) return fail("The virtual display ID already existed.");
    }
    for (unsigned attempt = 0; attempt < 100; ++attempt) {
        @autoreleasepool {
            if (!host_pipe_open()) return 0;
            if (!desktop_available()) return fail("The interactive desktop is no longer available.");
            if (CGDisplayIsActive(id) && CGDisplayPixelsWide(id) == initial.width &&
                CGDisplayPixelsHigh(id) == initial.height) {
                if (multi && !check_from_observer(id, initial, fps)) {
                    return fail("The system could not verify the current and alternate virtual display modes.");
                }
                if (!host_pipe_open()) return 0;
                if (multi && (!desktop_available() || !CGDisplayIsActive(id) ||
                              CGDisplayIsInMirrorSet(id) || CGDisplayPixelsWide(id) != initial.width ||
                              CGDisplayPixelsHigh(id) != initial.height)) {
                    return fail("The verified virtual display changed before it was ready.");
                }
                if (printf("READY %u\n", id) < 0 || fflush(stdout) != 0) {
                    return fail("The Host closed its status pipe.");
                }
                return hold_display(id, multi);
            }
            struct timespec delay = {.tv_sec = 0, .tv_nsec = 25000000};
            nanosleep(&delay, NULL);
        }
    }
    return fail("The virtual display did not become active.");
}

int main(int argc, const char **argv) {
    signal(SIGPIPE, SIG_IGN);
    @autoreleasepool {
        @try {
            return run(argc, argv);
        } @catch (__unused NSException *exception) {
            if (argc == 2 && strcmp(argv[1], "--check") == 0) {
                puts("{\"available\":false}");
                return 0;
            }
            return fail("The local preview API did not complete.");
        }
    }
}
