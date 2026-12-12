#import <Foundation/Foundation.h>
#define LOG_I 0
#define Log(level, ...) ((void)0)
#import "PLMobileBridge.m"

static const char *serverReply;
static const char *expectedProbeHost = "192.0.2.14";
static uint16_t expectedProbePort = 45686;
char *pl_mobile_read_pinned_server_info(const char *host, uint16_t port, const char *pin, const uint8_t *cert,
    size_t certLen, const uint8_t *key, size_t keyLen, char **error) {
    if (strcmp(host, expectedProbeHost) != 0 || port != expectedProbePort || strlen(pin) != 64) abort();
    if (serverReply) return strdup(serverReply);
    *error = strdup("simulated pre-enrollment TLS rejection");
    return NULL;
}
static int liveDisplayCalls;
static NSString *outputKey(char hex) {
    return [@"" stringByPaddingToLength:64 withString:[NSString stringWithFormat:@"%c", hex] startingAtIndex:0];
}

char *pl_mobile_mac_session_displays(const char *host, uint16_t port, const char *pin, const uint8_t *cert,
    size_t certLen, const uint8_t *key, size_t keyLen, const char *session, const char *expected,
    const char *target, char **error) {
    if (strcmp(host, "192.168.1.14") || port != 45713 || strcmp(pin, outputKey('A').UTF8String) ||
        certLen != 1 || cert[0] != 3 || keyLen != 1 || key[0] != 5 ||
        strcmp(session, "12345678-1234-1234-1234-123456789abc")) abort();
    BOOL read = !*expected && !*target;
    if ((liveDisplayCalls++ == 0 && !read) || (!read &&
        (strcmp(expected, outputKey('a').UTF8String) || strcmp(target, outputKey('b').UTF8String)))) abort();
    if (liveDisplayCalls == 3) {
        *error = strdup("Host session display request rejected (403)");
        return NULL;
    }
    NSData *reply = [NSJSONSerialization dataWithJSONObject:
        @[@{@"key": outputKey(read ? 'a' : 'b'), @"name": @"Fixture", @"capture": @YES}] options:0 error:NULL];
    return strdup([[NSString alloc] initWithData:reply encoding:NSUTF8StringEncoding].UTF8String);
}

char *pl_mobile_windows_session_display(const char *host, uint16_t port, const char *pin,
    const uint8_t *cert, size_t certLen, const uint8_t *key, size_t keyLen, const char *session, int action,
    const char *output, uint32_t width, uint32_t height, uint32_t fps, char **error) { abort(); }

int pl_mobile_query_text_focus(const char *host, uint16_t port, const char *pin, const uint8_t *cert,
    size_t certLen, const uint8_t *key, size_t keyLen, const char *session, char **error) {
    if (strcmp(host, "192.168.1.14") || port != 45713 || strcmp(pin, outputKey('A').UTF8String) ||
        certLen != 1 || cert[0] != 3 || keyLen != 1 || key[0] != 5 ||
        strcmp(session, "12345678-1234-1234-1234-123456789abc")) abort();
    return 1;
}

void pl_tunnel_free_string(char *output) { free(output); }

// Objective-C retains these instance methods when the linker discards the remaining bridge calls.
int pl_tunnel_alive(const PLMobileSession *session) { abort(); }
int pl_tunnel_file_transfer_port(const PLMobileSession *session) { abort(); }
void pl_tunnel_stop(PLMobileSession *session) { abort(); }

static void equal(uint16_t actual, uint16_t expected) {
    if (actual != expected) {
        fprintf(stderr, "expected %u, received %u\n", expected, actual);
        abort();
    }
}

int main(void) {
    @autoreleasepool {
        NSString *host = @"192.0.2.14";
        NSString *idValue = @"12345678-1234-1234-1234-123456789abc";
        NSString *pin = [@"" stringByPaddingToLength:64 withString:@"A" startingAtIndex:0];
        NSString *prefix = @"<root status_code=\"200\"><uniqueid>12345678-1234-1234-1234-123456789abc</uniqueid>";
        NSData *(^xml)(NSString *) = ^NSData *(NSString *tags) {
            return [[NSString stringWithFormat:@"%@%@</root>", prefix, tags] dataUsingEncoding:NSUTF8StringEncoding];
        };

        equal(PLExtractCompanionPortHint(xml(@"<PiuLinkCompanionPort>45713</PiuLinkCompanionPort>"), idValue), 45713);
        equal(PLExtractCompanionPortHint(xml(@""), idValue), 0);
        equal(PLExtractCompanionPortHint(xml(@"<PiuLinkCompanionPort>65536</PiuLinkCompanionPort>"), idValue), 0);
        equal(PLExtractCompanionPortHint(xml(@"<PiuLinkCompanionPort>45713</PiuLinkCompanionPort><PiuLinkCompanionPort>45713</PiuLinkCompanionPort>"), idValue), 0);
        equal(PLExtractCompanionPortHint(xml(@"<PiuLinkCompanionPort>45713</PiuLinkCompanionPort>"), @"other-host"), 0);

        NSError *error = nil;
        equal(PLResolveEnrollmentCompanionPort(host, 45686, idValue, pin, nil, nil, 45713, &error), 45713);
        if (error) abort();
        equal(PLResolveCompanionPort(host, 45686, idValue, pin, nil, nil, &error), 0);
        if (!error) abort();

        expectedProbePort = 48984;
        equal(PLResolveCompanionPort(host, 48984, idValue, pin, nil, nil, NULL), 48011);
        expectedProbePort = 47984;
        equal(PLResolveCompanionPort(host, 47984, idValue, pin, nil, nil, NULL), 48011);
        expectedProbePort = 45686;

        serverReply = "<root status_code=\"200\"><uniqueid>12345678-1234-1234-1234-123456789abc</uniqueid><PiuLinkCompanionPort>45714</PiuLinkCompanionPort></root>";
        equal(PLResolveEnrollmentCompanionPort(host, 45686, idValue, pin, nil, nil, 45713, NULL), 45714);
        expectedProbeHost = "127.0.0.1";
        equal(PLResolveCompanionPort(@"127.0.0.1", 45686, idValue, pin, nil, nil, NULL), 45714);
        expectedProbeHost = "192.0.2.14";
        serverReply = "<root status_code=\"200\"><uniqueid>wrong-host</uniqueid><PiuLinkCompanionPort>45714</PiuLinkCompanionPort></root>";
        equal(PLResolveEnrollmentCompanionPort(host, 45686, idValue, pin, nil, nil, 45713, NULL), 0);
        uint8_t certByte = 3;
        uint8_t keyByte = 5;
        NSMutableData *cert = [NSMutableData dataWithBytes:&certByte length:1];
        NSMutableData *key = [NSMutableData dataWithBytes:&keyByte length:1];
        PLLiveMacDisplays *display = [[PLLiveMacDisplays alloc] initWithAddress:@"192.168.1.14" port:45713
            pin:pin certificate:cert key:key session:idValue];
        ((uint8_t *)cert.mutableBytes)[0] = 4;
        ((uint8_t *)key.mutableBytes)[0] = 6;
        if (![display queryTextInputFocus:&error]) abort();
        NSArray<PLLiveMacOutput *> *before = [display read:NULL];
        NSArray<PLLiveMacOutput *> *after = [display capture:outputKey('b') from:outputKey('a') error:NULL];
        if (before.count != 1 || !before.firstObject.isCurrent || ![before.firstObject.key isEqual:outputKey('a')] ||
            after.count != 1 || !after.firstObject.isCurrent || ![after.firstObject.key isEqual:outputKey('b')]) abort();
        error = nil;
        if ([display read:&error] || !error || liveDisplayCalls != 3) abort();
        puts("Live display bridge kept its original pinned session route and credential bytes");
        printf("Unpaired same-host fallback, authoritative precedence, and strict hint rejection passed\n");
    }
    return 0;
}
