#import "PLMobileBridge.h"

#include <stdint.h>
#include <string.h>
#include <libxml/parser.h>

// Rust owns the session and every returned CString. Calls retaining no pointers take
// immutable NSData/NSString inputs that are kept alive for the duration of the call.
typedef struct PLMobileSession PLMobileSession;
typedef int (*PLDeviceSignature)(void *, const uint8_t *, size_t, uint8_t *, size_t, size_t *);

extern PLMobileSession *pl_tunnel_start_invite(const char *, const uint8_t *, size_t,
    const uint8_t *, size_t, const uint8_t *, size_t, char **);
extern int pl_tunnel_alive(const PLMobileSession *);
extern int pl_tunnel_file_transfer_port(const PLMobileSession *);
extern void pl_tunnel_stop(PLMobileSession *);
extern void pl_tunnel_free_string(char *);
extern char *pl_mobile_mac_session_displays(const char *, uint16_t, const char *,
    const uint8_t *, size_t, const uint8_t *, size_t, const char *, const char *, const char *, char **);
extern char *pl_mobile_windows_session_display(const char *, uint16_t, const char *,
    const uint8_t *, size_t, const uint8_t *, size_t, const char *, int, const char *, uint32_t, uint32_t, uint32_t, char **);
extern int pl_mobile_query_text_focus(const char *, uint16_t, const char *,
    const uint8_t *, size_t, const uint8_t *, size_t, const char *, char **);
extern char *pl_mobile_parse_access_invite(const char *, char **);
extern char *pl_mobile_certificate_pin(const uint8_t *, size_t, char **);
extern char *pl_mobile_read_access_pin(const char *, char **);
extern char *pl_mobile_read_access_pin_at(const char *, uint16_t, char **);
extern char *pl_mobile_read_pinned_server_info(const char *, uint16_t, const char *, const uint8_t *, size_t,
    const uint8_t *, size_t, char **);
extern char *pl_mobile_authorize_device_at(const char *, uint16_t, const char *, const uint8_t *, size_t,
    const uint8_t *, size_t, const uint8_t *, size_t, PLDeviceSignature, void *,
    const char *, const char *, const char *, int, char **);
extern char *pl_mobile_read_display_inventory_at(const char *, uint16_t, const char *, const uint8_t *, size_t,
    const uint8_t *, size_t, char **);
extern int pl_mobile_prepare_desktop_on_display_at(const char *, uint16_t, const char *, const uint8_t *, size_t,
    const uint8_t *, size_t, const char *, const char *, const char *, int, char **);
extern int pl_mobile_abort_desktop_at(const char *, uint16_t, const char *, const uint8_t *, size_t,
    const uint8_t *, size_t, const char *, char **);
extern char *pl_mobile_check_update(const char *, const char *, char **);
extern char *pl_mobile_prepare_confirmed_update(const char *, const char *, const char *, const char *, const char *, const char *, char **);

static NSString *PLTakeRustString(char *raw) {
    if (!raw) return nil;
    NSString *text = [NSString stringWithUTF8String:raw];
    pl_tunnel_free_string(raw);
    return text;
}

NSString *const PLMobileBridgeErrorDomain = @"PiuLinkRust";

static void PLFinishCall(char *rawError, BOOL success, NSError **error) {
    NSString *text = PLTakeRustString(rawError);
    if (!success && error) {
        PLMobileBridgeErrorCode code = PLMobileBridgeErrorGeneric;
        if ([text isEqualToString:@"device_access_unreachable"]) code = PLMobileBridgeErrorDeviceAccessUnreachable;
        if ([text isEqualToString:@"windows_capture_unidentified"]) code = PLMobileBridgeErrorWindowsCaptureUnidentified;
        *error = [NSError errorWithDomain:PLMobileBridgeErrorDomain code:code userInfo:@{
            NSLocalizedDescriptionKey: text ?: @"PiuLink could not complete the request."
        }];
    }
}

static NSString *PLTakeReply(char *raw, char *rawError, NSError **error) {
    NSString *reply = PLTakeRustString(raw);
    PLFinishCall(rawError, reply != nil, error);
    return reply;
}

static NSDictionary *PLReplyObject(char *raw, char *rawError, NSError **error) {
    NSString *reply = PLTakeReply(raw, rawError, error);
    if (!reply) return nil;
    id value = [NSJSONSerialization JSONObjectWithData:[reply dataUsingEncoding:NSUTF8StringEncoding]
        options:0 error:error];
    if ([value isKindOfClass:NSDictionary.class]) return value;
    if (value) PLFinishCall(NULL, NO, error);
    return nil;
}

@interface MobileSession ()
- (instancetype)initWithSession:(PLMobileSession *)session;
@end

@implementation MobileSession {
    PLMobileSession *_session;
}
- (instancetype)initWithSession:(PLMobileSession *)session {
    self = [super init];
    if (self) _session = session;
    return self;
}
- (BOOL)alive {
    @synchronized (self) { return pl_tunnel_alive(_session) != 0; }
}
- (uint16_t)fileTransferPort {
    @synchronized (self) { return (uint16_t)pl_tunnel_file_transfer_port(_session); }
}
- (void)stop {
    @synchronized (self) {
        PLMobileSession *session = _session;
        _session = NULL;
        if (session) pl_tunnel_stop(session);
    }
}
- (void)dealloc {
    if (_session) pl_tunnel_stop(_session);
}
@end

@interface PLLiveMacOutput ()
@property (nonatomic, copy, readwrite) NSString *key;
@property (nonatomic, copy, readwrite) NSString *name;
@property (nonatomic, readwrite, getter=isCurrent) BOOL current;
@end

@implementation PLLiveMacOutput
@end

@interface PLWindowsSuperScreenState ()
@property (nonatomic, readwrite, getter=isEnabled) BOOL enabled;
@property (nonatomic, readwrite) BOOL superScreenAvailable;
@property (nonatomic, copy, readwrite) NSString *displayName;
@property (nonatomic, copy, readwrite) NSString *outputKey;
@property (nonatomic, readwrite) NSInteger width, height, frameRate;
@property (nonatomic, copy, readwrite) NSDictionary *physicalDesktop;
@end

@implementation PLWindowsSuperScreenState
@end

@implementation PLLiveMacDisplays {
    NSString *_address, *_pin, *_session;
    uint16_t _port;
    NSData *_certificate, *_key;
}
- (instancetype)initWithAddress:(NSString *)address port:(uint16_t)port pin:(NSString *)pin
    certificate:(NSData *)certificate key:(NSData *)key session:(NSString *)session {
    self = [super init];
    if (self) {
        _address = [address copy];
        _port = port;
        _pin = [pin copy];
        _certificate = [certificate copy];
        _key = [key copy];
        _session = [session copy];
    }
    return self;
}
- (NSArray<PLLiveMacOutput *> *)loadFrom:(NSString *)current to:(NSString *)target error:(NSError **)error {
    char *rawError = NULL;
    char *raw = pl_mobile_mac_session_displays(_address.UTF8String, _port, _pin.UTF8String,
        _certificate.bytes, _certificate.length, _key.bytes, _key.length, _session.UTF8String,
        current.UTF8String, target.UTF8String, &rawError);
    NSString *reply = PLTakeReply(raw, rawError, error);
    if (!reply) return nil;
    NSData *data = [reply dataUsingEncoding:NSUTF8StringEncoding];
    NSArray *rows = [NSJSONSerialization JSONObjectWithData:data options:0 error:error];
    if (![rows isKindOfClass:NSArray.class]) return nil;
    NSMutableArray<PLLiveMacOutput *> *outputs = [NSMutableArray arrayWithCapacity:rows.count];
    for (NSDictionary *row in rows) {
        if (![row isKindOfClass:NSDictionary.class] || ![row[@"key"] isKindOfClass:NSString.class] ||
            ![row[@"name"] isKindOfClass:NSString.class] || ![row[@"capture"] isKindOfClass:NSNumber.class]) return nil;
        PLLiveMacOutput *output = [PLLiveMacOutput new];
        output.key = row[@"key"];
        output.name = row[@"name"];
        output.current = [row[@"capture"] boolValue];
        [outputs addObject:output];
    }
    return outputs;
}
- (NSArray<PLLiveMacOutput *> *)read:(NSError **)error {
    return [self loadFrom:@"" to:@"" error:error];
}
- (NSArray<PLLiveMacOutput *> *)capture:(NSString *)key from:(NSString *)current error:(NSError **)error {
    return [self loadFrom:current to:key error:error];
}
- (PLWindowsSuperScreenState *)runWindowsDisplayAction:(int)action output:(NSString *)output
        mode:(NSDictionary *)mode error:(NSError **)error {
    char *rawError = NULL;
    char *raw = pl_mobile_windows_session_display(_address.UTF8String, _port, _pin.UTF8String,
        _certificate.bytes, _certificate.length, _key.bytes, _key.length, _session.UTF8String, action,
        output.UTF8String, [mode[@"width"] unsignedIntValue], [mode[@"height"] unsignedIntValue],
        [mode[@"fps"] unsignedIntValue], &rawError);
    NSString *reply = PLTakeReply(raw, rawError, error);
    if (!reply) return nil;
    NSDictionary *fields = [NSJSONSerialization JSONObjectWithData:[reply dataUsingEncoding:NSUTF8StringEncoding]
        options:0 error:error];
    if (![fields isKindOfClass:NSDictionary.class]) return nil;
    NSDictionary *video = fields[@"video"];
    if (![video isKindOfClass:NSDictionary.class]) return nil;
    PLWindowsSuperScreenState *state = [PLWindowsSuperScreenState new];
    state.enabled = [fields[@"enabled"] boolValue];
    state.superScreenAvailable = [fields[@"superScreenAvailable"] boolValue];
    state.displayName = fields[@"displayName"];
    state.outputKey = [fields[@"outputKey"] isKindOfClass:NSString.class] ? fields[@"outputKey"] : nil;
    state.width = [video[@"width"] integerValue];
    state.height = [video[@"height"] integerValue];
    state.frameRate = [video[@"fps"] integerValue];
    if ([fields[@"physicalDesktop"] isKindOfClass:NSDictionary.class]) state.physicalDesktop = fields[@"physicalDesktop"];
    return state;
}
- (PLWindowsSuperScreenState *)windowsSuperScreen:(NSError **)error {
    return [self runWindowsDisplayAction:-1 output:nil mode:nil error:error];
}
- (PLWindowsSuperScreenState *)switchWindowsSuperScreen:(BOOL)enabled error:(NSError **)error {
    return [self runWindowsDisplayAction:enabled ? 1 : 0 output:nil mode:nil error:error];
}
- (PLWindowsSuperScreenState *)resizeWindowsPhysicalDisplay:(NSString *)output mode:(NSDictionary *)mode error:(NSError **)error {
    return [self runWindowsDisplayAction:2 output:output mode:mode error:error];
}
- (PLWindowsSuperScreenState *)changeWindowsStreamFrameRate:(NSInteger)fps output:(NSString *)output error:(NSError **)error {
    return [self runWindowsDisplayAction:3 output:output mode:@{@"width": @0, @"height": @0, @"fps": @(fps)} error:error];
}
- (BOOL)queryTextInputFocus:(NSError **)error {
    char *rawError = NULL;
    int active = pl_mobile_query_text_focus(_address.UTF8String, _port, _pin.UTF8String,
        _certificate.bytes, _certificate.length, _key.bytes, _key.length, _session.UTF8String, &rawError);
    PLFinishCall(rawError, active >= 0, error);
    return active == 1;
}
@end

@implementation MobileAccessInvite
@end
@implementation MobileAccessGrant
@end
@implementation MobileHostDisplay
@end

@interface MobileDisplayInventory ()
@property (nonatomic, copy) NSArray<MobileHostDisplay *> *displays;
@end

@implementation MobileDisplayInventory
- (NSInteger)count { return self.displays.count; }
- (MobileHostDisplay *)displayAt:(NSInteger)index {
    return index >= 0 && index < self.count ? self.displays[index] : nil;
}
- (MobileHostDisplay *)displayWithID:(NSString *)deviceID {
    for (MobileHostDisplay *display in self.displays) {
        if ([display.deviceID isEqualToString:deviceID]) return display;
    }
    return nil;
}
@end

MobileSession *MobileStartInvite(NSString *link, NSData *certificate, NSData *key, NSData *pin, NSError **error) {
    char *rawError = NULL;
    PLMobileSession *session = pl_tunnel_start_invite(link.UTF8String, certificate.bytes, certificate.length,
        key.bytes, key.length, pin.bytes, pin.length, &rawError);
    PLFinishCall(rawError, session != NULL, error);
    return session ? [[MobileSession alloc] initWithSession:session] : nil;
}

MobileAccessInvite *MobileParseAccessInvite(NSString *link, NSError **error) {
    char *rawError = NULL;
    char *raw = pl_mobile_parse_access_invite(link.UTF8String, &rawError);
    NSDictionary *result = PLReplyObject(raw, rawError, error);
    if (!result) return nil;
    MobileAccessInvite *invite = [MobileAccessInvite new];
    invite.hostID = result[@"hostId"];
    invite.hostKey = result[@"hostKey"];
    invite.secret = result[@"secret"];
    invite.hints = result[@"hints"];
    invite.lanOnly = [result[@"lanOnly"] boolValue];
    return invite;
}

NSString *MobileCertificatePin(NSData *certificate, NSError **error) {
    char *rawError = NULL;
    char *raw = pl_mobile_certificate_pin(certificate.bytes, certificate.length, &rawError);
    return PLTakeReply(raw, rawError, error);
}

NSString *MobileReadAccessPin(NSString *host, NSError **error) {
    char *rawError = NULL;
    char *raw = pl_mobile_read_access_pin(host.UTF8String, &rawError);
    return PLTakeReply(raw, rawError, error);
}

NSString *MobileReadAccessPinAt(NSString *host, uint16_t companionPort, NSError **error) {
    char *rawError = NULL;
    char *raw = pl_mobile_read_access_pin_at(host.UTF8String, companionPort, &rawError);
    return PLTakeReply(raw, rawError, error);
}

const uint16_t PLDefaultCompanionPort = 48011;
const uint16_t PLDefaultGameStreamHTTPSPort = 48984;
static const uint16_t PLLegacyGameStreamHTTPSPort = 47984;

static BOOL PLIsStandardGameStreamHTTPSPort(uint16_t port) {
    return port == PLDefaultGameStreamHTTPSPort || port == PLLegacyGameStreamHTTPSPort;
}

static NSString *PLServerInfoField(xmlNodePtr root, const char *name, BOOL *valid) {
    NSString *result = nil;
    for (xmlNodePtr node = root->children; node; node = node->next) {
        if (node->type != XML_ELEMENT_NODE || !xmlStrEqual(node->name, BAD_CAST name)) continue;
        if (result != nil || node->ns != NULL) {
            *valid = NO;
            return nil;
        }
        for (xmlNodePtr value = node->children; value; value = value->next) {
            if (value->type != XML_TEXT_NODE) {
                *valid = NO;
                return nil;
            }
        }
        xmlChar *content = xmlNodeGetContent(node);
        result = content ? [NSString stringWithUTF8String:(const char *)content] : @"";
        xmlFree(content);
        if (!result) *valid = NO;
    }
    return result;
}

static uint16_t PLParseCompanionPort(NSString *serverInfo, NSString *expectedHostID, BOOL requireAdvertisement) {
    const char *xml = serverInfo.UTF8String;
    if (!xml) return 0;
    size_t length = strlen(xml);
    if (!length || length > 65536) return 0;
    xmlDocPtr doc = xmlReadMemory(xml, (int)length, NULL, NULL, XML_PARSE_NONET | XML_PARSE_NOERROR | XML_PARSE_NOWARNING);
    if (!doc) return 0;
    xmlNodePtr root = xmlDocGetRootElement(doc);
    BOOL valid = root && !root->ns && xmlStrEqual(root->name, BAD_CAST "root") && !doc->intSubset && !doc->extSubset;
    uint16_t port = 0;
    if (valid) {
        xmlChar *status = xmlGetProp(root, BAD_CAST "status_code");
        valid = xmlStrEqual(status, BAD_CAST "200");
        xmlFree(status);
        NSString *hostID = PLServerInfoField(root, "uniqueid", &valid);
        NSString *advertised = PLServerInfoField(root, "PiuLinkCompanionPort", &valid);
        if (valid && hostID.length && expectedHostID.length &&
            [hostID caseInsensitiveCompare:expectedHostID] == NSOrderedSame) {
            if (advertised == nil) {
                if (!requireAdvertisement) port = PLDefaultCompanionPort;
            } else if (advertised.length >= 1 && advertised.length <= 5) {
                unsigned value = 0;
                for (NSUInteger index = 0; index < advertised.length; index++) {
                    unichar digit = [advertised characterAtIndex:index];
                    if (digit < '0' || digit > '9') { value = 0; break; }
                    value = value * 10 + (unsigned)(digit - '0');
                }
                if (value <= UINT16_MAX) port = (uint16_t)value;
            }
        }
    }
    xmlFreeDoc(doc);
    return port;
}

uint16_t PLExtractCompanionPortHint(NSData *serverInfo, NSString *expectedHostID) {
    if (serverInfo.length > 65536) return 0;
    NSString *xml = [[NSString alloc] initWithData:serverInfo encoding:NSUTF8StringEncoding];
    return PLParseCompanionPort(xml, expectedHostID, YES);
}

uint16_t PLResolveEnrollmentCompanionPort(NSString *host, uint16_t httpsPort, NSString *expectedHostID,
    NSString *pin, NSData *certificate, NSData *key, uint16_t sameHostHint, NSError **error) {
    if (!host.length || !expectedHostID.length || pin.length != 64) {
        PLFinishCall(NULL, NO, error);
        return 0;
    }

    // Invitation tunnels bind their companion relay to the fixed local port.
    NSString *route = [host.lowercaseString stringByTrimmingCharactersInSet:
        [NSCharacterSet characterSetWithCharactersInString:@"[]"]];
    uint16_t servicePort = httpsPort ?: PLDefaultGameStreamHTTPSPort;
    if (PLIsStandardGameStreamHTTPSPort(servicePort) && ([route isEqualToString:@"127.0.0.1"] ||
        [route isEqualToString:@"::1"] || [route isEqualToString:@"localhost"])) return PLDefaultCompanionPort;
    char *rawError = NULL;
    char *raw = pl_mobile_read_pinned_server_info(host.UTF8String, servicePort, pin.UTF8String,
        certificate.bytes, certificate.length, key.bytes, key.length, &rawError);
    NSString *serverInfo = PLTakeRustString(raw);
    if (!serverInfo) {
        // The GameStream TLS listener may reject a first-time client before its device
        // is authorized. A same-host discovery hint is usable only for the companion
        // handshake, which verifies the supplied SPKI before producing a device proof.
        uint16_t fallback = sameHostHint ?: (PLIsStandardGameStreamHTTPSPort(servicePort) ? PLDefaultCompanionPort : 0);
        PLFinishCall(rawError, fallback != 0, error);
        if (sameHostHint) {
            Log(LOG_I, @"First-use Host enrollment will verify the certificate on companion port %u", (unsigned)fallback);
        }
        return fallback;
    }
    uint16_t port = PLParseCompanionPort(serverInfo, expectedHostID, NO);
    PLFinishCall(rawError, port != 0, error);
    return port;
}

uint16_t PLResolveCompanionPort(NSString *host, uint16_t httpsPort, NSString *expectedHostID,
    NSString *pin, NSData *certificate, NSData *key, NSError **error) {
    return PLResolveEnrollmentCompanionPort(host, httpsPort, expectedHostID, pin, certificate, key, 0, error);
}

static int PLSignWithDeviceKey(void *context, const uint8_t *transcript, size_t length,
    uint8_t *signature, size_t capacity, size_t *written) {
    id<MobileDeviceSigner> signer = (__bridge id<MobileDeviceSigner>)context;
    NSData *data = [signer sign:[NSData dataWithBytes:transcript length:length] error:NULL];
    if (!data.length || data.length > capacity) return -1;
    memcpy(signature, data.bytes, data.length);
    *written = data.length;
    return 0;
}

MobileAccessGrant *MobileAuthorizeDevice(NSString *host, uint16_t companionPort, NSString *pin, NSData *certificate, NSData *key,
    id<MobileDeviceSigner> signer, NSString *name, NSString *password, NSString *secret, BOOL once, NSError **error) {
    NSData *publicKey = [signer publicKey:error];
    if (!publicKey.length) return nil;
    char *rawError = NULL;
    char *raw = pl_mobile_authorize_device_at(host.UTF8String, companionPort, pin.UTF8String, certificate.bytes, certificate.length,
        key.bytes, key.length, publicKey.bytes, publicKey.length, PLSignWithDeviceKey, (__bridge void *)signer,
        name.UTF8String, password.UTF8String, secret.UTF8String, once, &rawError);
    NSDictionary *result = PLReplyObject(raw, rawError, error);
    if (!result) return nil;
    MobileAccessGrant *grant = [MobileAccessGrant new];
    grant.status = result[@"status"];
    grant.certificate = [[NSData alloc] initWithBase64EncodedString:result[@"certificate"] options:0];
    grant.permit = result[@"permit"];
    return grant;
}

MobileDisplayInventory *MobileReadDisplayInventory(NSString *host, uint16_t companionPort, NSString *pin, NSData *certificate,
    NSData *key, NSError **error) {
    char *rawError = NULL;
    char *raw = pl_mobile_read_display_inventory_at(host.UTF8String, companionPort, pin.UTF8String,
        certificate.bytes, certificate.length, key.bytes, key.length, &rawError);
    NSDictionary *result = PLReplyObject(raw, rawError, error);
    if (!result) return nil;
    MobileDisplayInventory *inventory = [MobileDisplayInventory new];
    inventory.selectedDeviceID = result[@"selectedDeviceId"];
    inventory.exclusive = [result[@"exclusive"] boolValue];
    NSMutableArray<MobileHostDisplay *> *displays = [NSMutableArray new];
    for (NSDictionary *row in result[@"displays"]) {
        MobileHostDisplay *display = [MobileHostDisplay new];
        display.deviceID = row[@"deviceId"];
        display.name = row[@"name"];
        display.width = [row[@"width"] integerValue];
        display.height = [row[@"height"] integerValue];
        display.refreshRate = [row[@"refreshRate"] doubleValue];
        display.isPrimary = [row[@"isPrimary"] boolValue];
        display.isVirtual = [row[@"isVirtual"] boolValue];
        display.managedVirtual = [row[@"managedVirtual"] boolValue];
        [displays addObject:display];
    }
    inventory.displays = displays;
    return inventory;
}

BOOL MobilePrepareDesktopOnDisplay(NSString *host, uint16_t companionPort, NSString *pin, NSData *certificate, NSData *key,
    NSString *permit, NSString *requestID, NSString *displayID, BOOL exclusive, NSError **error) {
    char *rawError = NULL;
    BOOL success = pl_mobile_prepare_desktop_on_display_at(host.UTF8String, companionPort, pin.UTF8String,
        certificate.bytes, certificate.length, key.bytes, key.length, permit.UTF8String, requestID.UTF8String,
        displayID.UTF8String, exclusive, &rawError) == 0;
    PLFinishCall(rawError, success, error);
    return success;
}

BOOL MobileAbortDesktop(NSString *host, uint16_t companionPort, NSString *pin, NSData *certificate, NSData *key,
    NSString *requestID, NSError **error) {
    char *rawError = NULL;
    BOOL success = pl_mobile_abort_desktop_at(host.UTF8String, companionPort, pin.UTF8String, certificate.bytes, certificate.length,
        key.bytes, key.length, requestID.UTF8String, &rawError) == 0;
    PLFinishCall(rawError, success, error);
    return success;
}

NSString *MobileCheckUpdate(NSString *channel, NSString *installed, NSError **error) {
    char *rawError = NULL;
    char *raw = pl_mobile_check_update(channel.UTF8String, installed.UTF8String, &rawError);
    return PLTakeReply(raw, rawError, error);
}

NSString *MobilePrepareConfirmedUpdate(NSString *channel, NSString *installed, NSString *cache, NSString *seed,
    NSString *version, NSString *sha256, NSError **error) {
    char *rawError = NULL;
    char *raw = pl_mobile_prepare_confirmed_update(channel.UTF8String, installed.UTF8String, cache.UTF8String,
        seed.UTF8String, version.UTF8String, sha256.UTF8String, &rawError);
    return PLTakeReply(raw, rawError, error);
}
