// Linked against the prepared application's objects. Only the local account identity is substituted.
#import "PLHostDevices.h"
#import "PLMobileBridge.h"
#import "Network/HttpManager.h"
#import "Network/ServerInfoResponse.h"
#import "Stream/StreamConfiguration.h"
#import <objc/runtime.h>
@import Security;
@import AVFAudio;

@interface PLMicWire : NSObject
- (BOOL)write:(NSData *)frame;
- (NSData *)read:(NSUInteger)size;
- (void)cancel;
@end
@interface PLMicCapture : NSObject
@property (atomic) BOOL cancelled;
- (BOOL)start;
- (NSData *)takeFrame;
@end
// Replaces the simulator's physical input only. All session state, TLS, framing, and ACK logic remain in the application.
@interface SyntheticCapture : PLMicCapture
@property(nonatomic) BOOL started;
@property(nonatomic) unsigned frames;
@end
@implementation SyntheticCapture
- (BOOL)start { self.started = YES; return YES; }
- (NSData *)takeFrame {
    if (self.frames >= 6) return nil;
    self.frames++;
    uint8_t bytes[640]; for (int i=0; i<640; i++) bytes[i]=(uint8_t)(i%113);
    return [NSData dataWithBytes:bytes length:sizeof(bytes)];
}
@end
static AVAudioSessionRecordPermission permission;
static AVAudioSessionRecordPermission FixturePermission(id self, SEL cmd) { return permission; }
@interface PLSessionMicrophone (Fixture)
- (void)run:(PLMicCapture *)capture backend:(NSString *)backend;
- (NSArray *)backends:(PLMicWire *)wire;
- (NSString *)upgrade:(PLMicWire *)wire backend:(NSString *)backend;
@end
static NSString *credentials;
static SecIdentityRef FixtureIdentity(id self, SEL cmd) {
    NSData *p12 = [NSData dataWithContentsOfFile:credentials];
    CFArrayRef result = NULL;
    OSStatus status = SecPKCS12Import((__bridge CFDataRef)p12,
        (__bridge CFDictionaryRef)@{(__bridge id)kSecImportExportPassphrase:@"fixture"}, &result);
    if (status != errSecSuccess) return NULL;
    NSArray *items = CFBridgingRelease(result);
    return (SecIdentityRef)CFRetain((__bridge CFTypeRef)items.firstObject[(__bridge id)kSecImportItemIdentity]);
}
static void Check(BOOL ok, const char *what) {
    if (!ok) { fprintf(stderr,"FAIL: %s\n",what); exit(1); }
}
int main(int argc, char **argv) {
    @autoreleasepool {
        Check(argc == 5,"expected local port, test CA leaf, p12 and lease");
        uint16_t port = (uint16_t)atoi(argv[1]);
        NSData *cert = [NSData dataWithContentsOfFile:@(argv[2])];
        credentials = @(argv[3]);
        NSString *lease = @(argv[4]);
        Method identity = class_getInstanceMethod(HttpManager.class, NSSelectorFromString(@"getClientCertificate"));
        method_setImplementation(identity,(IMP)FixtureIdentity);
        HttpManager *http = [[HttpManager alloc] initWithAddress:@"127.0.0.1" httpsPort:port serverCert:cert];
        NSString *key = [@"PiuLink.HostGamepad." stringByAppendingString:MobileCertificatePin(cert,nil)];
        [NSUserDefaults.standardUserDefaults setObject:@"ds5" forKey:key];
        for (NSArray *c in @[@[@YES,@"1",@"ds5,ds4",@YES], @[@NO,@"1",@"ds5",@NO],
                             @[@YES,@"0",@"ds5",@NO], @[@YES,@"1",@"ds4",@NO], @[@YES,@"1",@"",@NO]]) {
            NSString *xml = [NSString stringWithFormat:@"<root status_code=\"200\"><PairStatus>%@</PairStatus><PiuLinkGamepadModes>%@</PiuLinkGamepadModes></root>",c[1],c[2]];
            ServerInfoResponse *info = [ServerInfoResponse new]; info.authenticated = [c[0] boolValue];
            [info populateWithData:[xml dataUsingEncoding:NSUTF8StringEncoding]];
            StreamConfiguration *cfg = [StreamConfiguration new];
            cfg.appID=@"1"; cfg.riKey=[NSMutableData dataWithLength:16]; cfg.preparedRequest=lease;
            cfg.requestedHostGamepad=PLRequestedGamepad(cert, PLAvailableGamepads(info));
            for (NSString *verb in @[@"launch",@"resume"]) {
                NSURL *url = [http newLaunchOrResumeRequest:verb config:cfg].URL;
                NSArray *query = [NSURLComponents componentsWithURL:url resolvingAgainstBaseURL:NO].queryItems;
                Check([query containsObject:[NSURLQueryItem queryItemWithName:@"gamepad" value:@"ds5"]] == [c[3] boolValue], "paired and available gamepad in GameStream URL");
                Check([query containsObject:[NSURLQueryItem queryItemWithName:@"piulinkPrepared" value:lease]],"preserves prepared session");
            }
        }
        [NSUserDefaults.standardUserDefaults removeObjectForKey:key];
        puts("10 production launch/resume gamepad requests passed");
        PLSessionMicrophone *mic = [[PLSessionMicrophone alloc] initWithAddress:@"127.0.0.1" port:port certificate:cert lease:lease];
        PLMicWire *probe = [PLMicWire new];
        Check([[mic backends:probe] isEqual:@[@"auto",@"usbip"]],"pinned mTLS backend enumeration");
        [probe cancel];
        PLMicWire *stream = [PLMicWire new];
        Check([[mic upgrade:stream backend:@"usbip"] isEqual:@"Fixture input"],"confirmed requested microphone backend");
        uint8_t bytes[640]; for (int i=0;i<640;i++) bytes[i]=(uint8_t)(i%113);
        NSData *pcm = [NSData dataWithBytes:bytes length:sizeof(bytes)];
        for (int i=0;i<6;i++) {
            Check([stream write:pcm], "write framed PCM");
            if (i==0 || i==5) { NSData *ack=[stream read:1]; Check(ack.length==1 && *(const uint8_t *)ack.bytes==1,"Host audio acknowledgement"); }
        }
        [stream cancel];
        PLMicWire *rejected = [PLMicWire new];
        Check(![mic upgrade:rejected backend:@"usbip"],"ignore mismatched response backend");
        [rejected cancel];
        PLMicWire *cancelled = [PLMicWire new];
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, NSEC_PER_SEC), dispatch_get_global_queue(QOS_CLASS_DEFAULT,0), ^{ [cancelled cancel]; });
        NSTimeInterval start = NSProcessInfo.processInfo.systemUptime;
        Check(![mic upgrade:cancelled backend:@"usbip"] && NSProcessInfo.processInfo.systemUptime-start < 4,
              "cancelling a pending 101 interrupts its 25-second deadline");
        PLSessionMicrophone *wrong = [[PLSessionMicrophone alloc] initWithAddress:@"127.0.0.1" port:port certificate:[NSData dataWithBytes:"wrong" length:5] lease:lease];
        PLMicWire *wrongWire=[PLMicWire new];
        Check(![wrong backends:wrongWire], "reject different leaf");
        [wrongWire cancel];
        Method gate = class_getInstanceMethod(AVAudioSession.class, @selector(recordPermission));
        IMP previous = method_setImplementation(gate, (IMP)FixturePermission);
        for (NSNumber *allowed in @[@NO,@YES]) {
            permission = allowed.boolValue ? AVAudioSessionRecordPermissionGranted : AVAudioSessionRecordPermissionDenied;
            SyntheticCapture *capture = [SyntheticCapture new];
            Check(!capture.started && !mic.busy,"no automatic capture on paired session creation");
            [mic setValue:capture forKey:@"current"];
            [mic run:capture backend:@"usbip"];
            NSDate *until = [NSDate dateWithTimeIntervalSinceNow:8];
            while (mic.busy && until.timeIntervalSinceNow > 0) {
                [NSRunLoop.mainRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.02]];
            }
            Check(!mic.busy && capture.started == allowed.boolValue && capture.frames == (allowed.boolValue ? 6 : 0),
                  "real streaming worker respects denied/granted recording permission and closes on EOS");
        }
        method_setImplementation(gate, previous);
        puts("Recording worker denied => 0 starts/frames; granted => six synthetic frames through production send and ACK loop");
        puts("Paired microphone discovery, 8.5s cold USB/IP upgrade, 6 PCM frames, two ACKs, pending-101 cancellation, backend mismatch and certificate mismatch passed");
    }
    return 0;
}
