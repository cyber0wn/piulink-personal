#pragma once

#import <Foundation/Foundation.h>
#if __has_include("../PiuLinkRust/integration/portable/piulink_portable.h")
#include "../PiuLinkRust/integration/portable/piulink_portable.h"
#else
#include "piulink_portable.h"
#endif
#include <stdint.h>

// The Apple layer supplies addresses and ports from the selected Host record.
// Keep endpoint validation in the shared Rust client.
static inline BOOL PLSharedRustDirectRoute(NSString *address, NSUInteger httpPort, NSUInteger httpsPort) {
    return httpPort <= UINT16_MAX && httpsPort <= UINT16_MAX &&
        pl_client_engine_direct_lan_route(address.UTF8String, (uint16_t)httpPort, (uint16_t)httpsPort);
}

static inline BOOL PLSharedRustVerifiedRoute(BOOL verifiedServerInfo, NSString *address,
    NSUInteger httpPort, NSUInteger httpsPort, NSString *sessionURL) {
    return verifiedServerInfo && httpPort <= UINT16_MAX && httpsPort <= UINT16_MAX &&
        pl_client_engine_verified_lan_route(address.UTF8String, (uint16_t)httpPort, (uint16_t)httpsPort,
            sessionURL.UTF8String);
}
