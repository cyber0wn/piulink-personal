#import <Foundation/Foundation.h>
#include <IOKit/hidsystem/IOHIDUserDevice.h>
#include <Security/SecTask.h>
#include <dispatch/dispatch.h>
#include <mach/mach_time.h>
#include <stdbool.h>

bool pl_macos_gamepad_authorized(void) {
    SecTaskRef task = SecTaskCreateFromSelf(kCFAllocatorDefault);
    if (task == NULL) return false;
    CFTypeRef value = SecTaskCopyValueForEntitlement(
        task, CFSTR("com.apple.developer.hid.virtual.device"), NULL);
    bool allowed = value != NULL && CFGetTypeID(value) == CFBooleanGetTypeID()
        && CFBooleanGetValue((CFBooleanRef)value);
    if (value != NULL) CFRelease(value);
    CFRelease(task);
    return allowed;
}

IOHIDUserDeviceRef pl_macos_gamepad_create(
    const uint8_t *descriptor, size_t length, const char *product) {
    if (!pl_macos_gamepad_authorized()) return NULL;
    @autoreleasepool {
        NSDictionary *properties = @{
            @kIOHIDReportDescriptorKey: [NSData dataWithBytes:descriptor length:length],
            @kIOHIDProductKey: [NSString stringWithUTF8String:product],
            @kIOHIDManufacturerKey: @"PiuLink",
            @kIOHIDTransportKey: @"Virtual",
        };
        dispatch_queue_t queue = dispatch_queue_create("org.piulink.virtual-gamepad", DISPATCH_QUEUE_SERIAL);
        if (queue == NULL) return NULL;
        // Create the kernel device synchronously so a refused registration is
        // reported before returning a handle. No kernel callbacks are needed.
        IOHIDUserDeviceRef device = IOHIDUserDeviceCreateWithProperties(
            kCFAllocatorDefault, (__bridge CFDictionaryRef)properties, 0);
        if (device == NULL) return NULL;
        IOHIDUserDeviceSetDispatchQueue(device, queue);
        IOHIDUserDeviceSetCancelHandler(device, ^{ CFRelease(device); });
        IOHIDUserDeviceActivate(device);
        return device;
    }
}

int32_t pl_macos_gamepad_report(IOHIDUserDeviceRef device, const uint8_t *data, size_t length) {
    return IOHIDUserDeviceHandleReportWithTimeStamp(device, mach_absolute_time(), data, (CFIndex)length);
}

void pl_macos_gamepad_cancel(IOHIDUserDeviceRef device) {
    // The dispatch queue owns completion. Release only from the cancel handler.
    IOHIDUserDeviceCancel(device);
}
