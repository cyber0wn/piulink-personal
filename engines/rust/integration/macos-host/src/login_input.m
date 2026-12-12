#import <Foundation/Foundation.h>
#import <CoreGraphics/CoreGraphics.h>
#include <libproc.h>
#include <string.h>

// Select loginwindow from this WindowServer session. A PID found by process
// name alone could belong to another logged-in account or an unrelated app.
pid_t pl_macos_visible_loginwindow(void) {
    @autoreleasepool {
        NSArray *windows = CFBridgingRelease(CGWindowListCopyWindowInfo(
            kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements, kCGNullWindowID));
        pid_t selected = 0;
        for (NSDictionary *window in windows) {
            if (![window[(__bridge NSString *)kCGWindowOwnerName] isEqualToString:@"loginwindow"])
                continue;
            pid_t pid = [window[(__bridge NSString *)kCGWindowOwnerPID] intValue];
            char path[PROC_PIDPATHINFO_MAXSIZE] = {0};
            if (pid <= 0 || proc_pidpath(pid, path, sizeof(path)) <= 0 ||
                strcmp(path, "/System/Library/CoreServices/loginwindow.app/Contents/MacOS/loginwindow") != 0)
                continue;
            if (selected != 0 && selected != pid) return 0;
            selected = pid;
        }
        return selected;
    }
}
