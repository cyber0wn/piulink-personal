#import "PLSharedRustRoute.h"
#import "PLStreamEngine.h"

static void check(BOOL result, BOOL expected, NSString *name) {
    if (result != expected) {
        fprintf(stderr, "Unexpected shared Rust route result: %s\n", name.UTF8String);
        abort();
    }
}

int main(void) {
    @autoreleasepool {
        NSString *host = @"192.168.1.14";
        NSString *standard = @"rtspenc://192.168.1.14:48010";
        NSString *custom = @"rtspenc://192.168.1.14:45712";

        check(PLSharedRustVerifiedRoute(YES, host, 47989, 47984, standard), YES, @"standard GameStream ports");
        check(PLSharedRustVerifiedRoute(YES, host, 45691, 45686, custom), YES, @"verified custom GameStream ports");
        check(PLSharedRustVerifiedRoute(NO, host, 45691, 45686, custom), NO, @"unverified or HTTP fallback response");
        check(PLSharedRustVerifiedRoute(YES, host, 45691, 47984, custom), NO, @"HTTPS port from different route");
        check(PLSharedRustVerifiedRoute(YES, host, 45691, 45686, standard), NO, @"RTSP port from different route");
        check(PLSharedRustVerifiedRoute(YES, host, 47989, 47984, custom), NO, @"custom RTSP on standard route");
        check(PLSharedRustVerifiedRoute(YES, host, 45691, 45686, @"rtspenc://192.168.1.15:45712"), NO, @"different Host");
        check(PLSharedRustVerifiedRoute(YES, host, 45691, 45686, @"rtsp://192.168.1.14:45712"), NO, @"plain RTSP");
        check(PLSharedRustVerifiedRoute(YES, host, 45691, 45686, @"rtspenc://192.168.1.14"), NO, @"omitted explicit RTSP port");
        check(PLSharedRustVerifiedRoute(YES, host, 45691, 45686, @"rtspenc://192.168.1.14:45712?x"), NO, @"ambiguous port for Rust parser");
        check(PLSharedRustVerifiedRoute(YES, host, 45691, 45686, @"rtspenc://other@192.168.1.14:45712"), NO, @"userinfo in authority");

        check(PLSharedRustDirectRoute(host, 5, 0), NO, @"zero HTTPS port");
        check(PLSharedRustDirectRoute(host, 6, 1), YES, @"smallest nonzero port pair");
        check(PLSharedRustVerifiedRoute(YES, host, 65514, 65509, @"rtspenc://192.168.1.14:65535"), YES, @"maximum RTSP port");
        check(PLSharedRustDirectRoute(host, 65515, 65510), NO, @"RTSP port overflow");
        check(PLSharedRustDirectRoute(host, NSUIntegerMax, 0), NO, @"unrepresentable base port");
        check(PLSharedRustDirectRoute(@"10.20.30.40", 45691, 45686), YES, @"private 10/8 route");
        check(PLSharedRustDirectRoute(@"172.31.30.40", 45691, 45686), YES, @"private 172.16/12 route");
        check(PLSharedRustDirectRoute(@"172.32.30.40", 45691, 45686), NO, @"public IPv4 route");
        check(PLSharedRustDirectRoute(@"100.64.30.40", 45691, 45686), NO, @"overlay IPv4 route");
        check(PLSharedRustDirectRoute(@"127.0.0.1", 45691, 45686), NO, @"loopback route");
        check(PLSharedRustDirectRoute(@"fd00::1", 45691, 45686), NO, @"IPv6 route");
        check(PLSharedRustDirectRoute(@"host.local", 45691, 45686), NO, @"noncanonical endpoint");
        NSString *suite = [@"PiuLink.SharedRustSelection.Test." stringByAppendingString:NSUUID.UUID.UUIDString];
        NSUserDefaults *defaults = [[NSUserDefaults alloc] initWithSuiteName:suite];
        check(PLSharedRustClientEnabled(defaults), YES, @"missing preference enables the Rust receiver");
        [defaults setBool:NO forKey:PLSharedRustClientPreference];
        check(PLSharedRustClientEnabled(defaults), NO, @"explicitly disabled receiver stays disabled");
        [defaults setBool:YES forKey:PLSharedRustClientPreference];
        check(PLSharedRustClientEnabled(defaults), YES, @"explicitly enabled receiver stays enabled");
        [defaults removePersistentDomainForName:suite];

        check(PLSharedRustMediaEligible(VIDEO_FORMAT_H264, AUDIO_CONFIGURATION_STEREO), YES, @"H.264 plus stereo");
        check(PLSharedRustMediaEligible(VIDEO_FORMAT_H264 | VIDEO_FORMAT_H265, AUDIO_CONFIGURATION_STEREO), YES,
              @"automatic H.264/HEVC SDR plus stereo");
        check(PLSharedRustMediaEligible(VIDEO_FORMAT_H265_MAIN10, AUDIO_CONFIGURATION_STEREO), NO, @"HEVC HDR");
        check(PLSharedRustMediaEligible(VIDEO_FORMAT_AV1_MAIN8, AUDIO_CONFIGURATION_STEREO), NO, @"AV1");
        check(PLSharedRustMediaEligible(VIDEO_FORMAT_H265, AUDIO_CONFIGURATION_51_SURROUND), NO, @"HEVC surround");
        check(PLSharedRustMediaEligible(0, AUDIO_CONFIGURATION_STEREO), NO, @"no selected video format");
        check(PLSharedRustHostSupportsSelectedVideo(VIDEO_FORMAT_H264 | VIDEO_FORMAT_H265, SCM_HEVC), YES, @"HEVC Host");
        check(PLSharedRustHostSupportsSelectedVideo(VIDEO_FORMAT_H265, SCM_H264), NO, @"Host does not offer HEVC");
        puts("Shared Rust preferences, media eligibility and pinned LAN routing passed");
    }
    return 0;
}
