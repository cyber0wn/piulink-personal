#import "PLHostDevices.h"
#import "HttpManager.h"
#import "ServerInfoResponse.h"
#import "PLMobileBridge.h"
@import AVFoundation;
@import AudioToolbox;
@import Network;
@import Security;

// The existing GameStream credential loader returns a retained identity from its own PKCS#12.
@interface HttpManager (PLPairedIdentity)
- (SecIdentityRef)getClientCertificate;
@end

NSArray<NSString *> *PLAvailableGamepads(ServerInfoResponse *info) {
    if (!info.authenticated || ![info isStatusOk] || ![[info getStringTag:@"PairStatus"] isEqualToString:@"1"]) return @[];
    NSArray *reported = [[info getStringTag:@"PiuLinkGamepadModes"] componentsSeparatedByString:@","];
    NSMutableArray *modes = [NSMutableArray array];
    for (NSString *value in @[@"ds5", @"ds4", @"x360"]) if ([reported containsObject:value]) [modes addObject:value];
    return modes;
}

static NSString *PLGamepadKey(NSData *certificate) {
    NSString *pin = certificate.length ? MobileCertificatePin(certificate, nil) : nil;
    return pin.length == 64 ? [@"PiuLink.HostGamepad." stringByAppendingString:pin] : nil;
}

NSString *PLRequestedGamepad(NSData *certificate, NSArray<NSString *> *available) {
    NSString *key = PLGamepadKey(certificate);
    NSString *choice = key ? [NSUserDefaults.standardUserDefaults stringForKey:key] : nil;
    return choice && [available containsObject:choice] ? choice : nil;
}

static void PLAnchor(UIAlertController *sheet, UIViewController *owner, UIView *source) {
    UIView *anchor = source ?: owner.view;
    sheet.popoverPresentationController.sourceView = anchor;
    sheet.popoverPresentationController.sourceRect = CGRectMake(CGRectGetMidX(anchor.bounds), CGRectGetMidY(anchor.bounds), 1, 1);
}

void PLChooseGamepad(UIViewController *owner, UIView *source, NSData *certificate, NSArray<NSString *> *available) {
    if (!owner.viewIfLoaded.window || owner.presentedViewController) return;
    NSString *key = PLGamepadKey(certificate);
    if (!key) return;
    UIAlertController *sheet = [UIAlertController alertControllerWithTitle:@"主机手柄"
        message:available.count ? @"选择将在下次启动或恢复串流时生效。" : @"这台主机使用默认手柄。"
        preferredStyle:UIAlertControllerStyleActionSheet];
    NSDictionary *names = @{@"default": @"主机默认", @"ds5": @"DualSense（USB/IP）", @"ds4": @"DualShock 4", @"x360": @"Xbox 360"};
    NSString *selected = PLRequestedGamepad(certificate, available) ?: @"default";
    for (NSString *mode in [@[@"default"] arrayByAddingObjectsFromArray:available]) {
        NSString *title = [mode isEqual:selected] ? [names[mode] stringByAppendingString:@" ✓"] : names[mode];
        [sheet addAction:[UIAlertAction actionWithTitle:title style:UIAlertActionStyleDefault handler:^(UIAlertAction *action) {
            if ([mode isEqual:@"default"]) [NSUserDefaults.standardUserDefaults removeObjectForKey:key];
            else [NSUserDefaults.standardUserDefaults setObject:mode forKey:key];
        }]];
    }
    [sheet addAction:[UIAlertAction actionWithTitle:@"取消" style:UIAlertActionStyleCancel handler:nil]];
    PLAnchor(sheet, owner, source);
    [owner presentViewController:sheet animated:YES completion:nil];
}

// All synchronous I/O below runs on the microphone worker. Network callbacks use a separate queue.
@interface PLMicWire : NSObject
@property (atomic, strong) nw_connection_t connection;
@property (atomic) BOOL cancelled;
@property (nonatomic, strong) NSMutableData *pending;
- (BOOL)open:(NSString *)address port:(uint16_t)port certificate:(NSData *)certificate;
- (BOOL)write:(NSData *)data;
- (NSData *)read:(NSUInteger)length;
- (NSDictionary *)headers:(NSInteger)status;
- (void)cancel;
@end

@implementation PLMicWire
static BOOL PLMicWait(dispatch_semaphore_t signal) {
    return dispatch_semaphore_wait(signal, dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC)) == 0;
}
- (BOOL)open:(NSString *)address port:(uint16_t)port certificate:(NSData *)certificate {
    self.pending = [NSMutableData data];
    SecIdentityRef identity = [[HttpManager new] getClientCertificate];
    if (!identity || !certificate.length || !address.length || !port) {
        if (identity) CFRelease(identity);
        return NO;
    }
    sec_identity_t local = sec_identity_create(identity);
    CFRelease(identity);
    if (!local) return NO;
    dispatch_queue_t events = dispatch_queue_create("labs.atipiu.piulink.microphone.network", DISPATCH_QUEUE_SERIAL);
    nw_parameters_t parameters = nw_parameters_create_secure_tcp(^(nw_protocol_options_t tls) {
        sec_protocol_options_t options = nw_tls_copy_sec_protocol_options(tls);
        sec_protocol_options_set_min_tls_protocol_version(options, tls_protocol_version_TLSv12);
        sec_protocol_options_set_local_identity(options, local);
        sec_protocol_options_set_verify_block(options, ^(sec_protocol_metadata_t meta, sec_trust_t trust, sec_protocol_verify_complete_t verify) {
            SecTrustRef chain = sec_trust_copy_ref(trust);
            NSArray *certificates = chain ? CFBridgingRelease(SecTrustCopyCertificateChain(chain)) : nil;
            SecCertificateRef leaf = (__bridge SecCertificateRef)certificates.firstObject;
            NSData *actual = leaf ? CFBridgingRelease(SecCertificateCopyData(leaf)) : nil;
            verify([actual isEqualToData:certificate]);
            if (chain) CFRelease(chain);
        }, events);
    }, NW_PARAMETERS_DEFAULT_CONFIGURATION);
    nw_endpoint_t endpoint = nw_endpoint_create_host(address.UTF8String, [@(port).stringValue UTF8String]);
    nw_connection_t c = nw_connection_create(endpoint, parameters);
    self.connection = c;
    if (self.cancelled) { nw_connection_cancel(c); return NO; }
    dispatch_semaphore_t ready = dispatch_semaphore_create(0);
    __block BOOL connected = NO;
    nw_connection_set_queue(c, events);
    nw_connection_set_state_changed_handler(c, ^(nw_connection_state_t state, nw_error_t error) {
        if (state == nw_connection_state_ready) { connected = YES; dispatch_semaphore_signal(ready); }
        else if (state == nw_connection_state_failed || state == nw_connection_state_cancelled) dispatch_semaphore_signal(ready);
    });
    nw_connection_start(c);
    return PLMicWait(ready) && connected;
}
- (void)cancel { self.cancelled = YES; nw_connection_t c = self.connection; if (c) nw_connection_cancel(c); }
- (void)dealloc { [self cancel]; }
- (BOOL)write:(NSData *)data {
    nw_connection_t c = self.connection;
    if (!c) return NO;
    dispatch_semaphore_t sent = dispatch_semaphore_create(0);
    __block BOOL success = NO;
    // NSData backs this asynchronous send even if the worker times out.
    dispatch_data_t bytes = dispatch_data_create(data.bytes, data.length, dispatch_get_global_queue(QOS_CLASS_DEFAULT, 0), ^{ (void)data; });
    nw_connection_send(c, bytes, NW_CONNECTION_DEFAULT_MESSAGE_CONTEXT, false, ^(nw_error_t error) {
        success = error == nil; dispatch_semaphore_signal(sent);
    });
    return PLMicWait(sent) && success;
}
- (NSData *)chunkUntil:(dispatch_time_t)deadline {
    nw_connection_t c = self.connection;
    if (!c) return nil;
    dispatch_semaphore_t received = dispatch_semaphore_create(0);
    __block NSData *result = nil;
    nw_connection_receive(c, 1, 4096, ^(dispatch_data_t content, nw_content_context_t context, bool complete, nw_error_t error) {
        if (content && !error) {
            const void *bytes = NULL; size_t size = 0;
            dispatch_data_t map = dispatch_data_create_map(content, &bytes, &size);
            if (map && size) result = [NSData dataWithBytes:bytes length:size];
        }
        dispatch_semaphore_signal(received);
    });
    return dispatch_semaphore_wait(received, deadline) == 0 ? result : nil;
}
- (NSData *)read:(NSUInteger)n {
    dispatch_time_t deadline = dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC);
    while (self.pending.length < n) {
        NSData *chunk = [self chunkUntil:deadline];
        if (!chunk.length) return nil;
        [self.pending appendData:chunk];
    }
    NSData *data = [self.pending subdataWithRange:NSMakeRange(0, n)];
    [self.pending replaceBytesInRange:NSMakeRange(0, n) withBytes:NULL length:0];
    return data;
}
- (NSDictionary *)headers:(NSInteger)status {
    NSData *end = [@"\r\n\r\n" dataUsingEncoding:NSASCIIStringEncoding];
    // USB/IP may enumerate its input endpoint before accepting the upgrade.
    dispatch_time_t deadline = dispatch_time(DISPATCH_TIME_NOW, (status == 101 ? 25 : 5) * NSEC_PER_SEC);
    while (self.pending.length <= 8192) {
        NSRange range = [self.pending rangeOfData:end options:0 range:NSMakeRange(0, self.pending.length)];
        if (range.location == NSNotFound) {
            NSData *chunk = [self chunkUntil:deadline];
            if (!chunk.length) return nil;
            [self.pending appendData:chunk];
            continue;
        }
        NSString *raw = [[NSString alloc] initWithData:[self read:NSMaxRange(range)] encoding:NSASCIIStringEncoding];
        NSArray *lines = [raw componentsSeparatedByString:@"\r\n"];
        if (![lines.firstObject hasPrefix:[NSString stringWithFormat:@"HTTP/1.1 %ld ", (long)status]]) return nil;
        NSMutableDictionary *result = [NSMutableDictionary dictionary];
        for (NSString *line in [lines subarrayWithRange:NSMakeRange(1, lines.count - 1)]) {
            NSRange colon = [line rangeOfString:@":"];
            if (!line.length) continue;
            if (!colon.length) return nil;
            NSString *key = [[line substringToIndex:colon.location] lowercaseString];
            if (result[key]) return nil;
            result[key] = [[line substringFromIndex:NSMaxRange(colon)] stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceCharacterSet];
        }
        return result;
    }
    return nil;
}
@end

@interface PLMicCapture : NSObject
@property (atomic) BOOL cancelled;
@property (nonatomic, strong) PLMicWire *wire;
@property (atomic, strong) PLMicWire *probe;
- (BOOL)start;
- (void)stop;
- (NSData *)takeFrame;
@end

@implementation PLMicCapture {
    NSCondition *_condition;
    NSMutableData *_pcm;
    AudioQueueRef _audio;
    NSString *_category, *_mode;
    AVAudioSessionCategoryOptions _options;
}
- (instancetype)init {
    if ((self = [super init])) { _condition = [NSCondition new]; _pcm = [NSMutableData data]; _wire = [PLMicWire new]; }
    return self;
}
- (void)enqueueBytes:(const void *)bytes count:(UInt32)count {
    [_condition lock];
    if (!self.cancelled && _pcm.length + count <= 640 * 12) {
        [_pcm appendBytes:bytes length:count]; [_condition signal];
    }
    [_condition unlock];
}
static void PLMicInput(void *context, AudioQueueRef queue, AudioQueueBufferRef buffer,
                       const AudioTimeStamp *stamp, UInt32 packets, const AudioStreamPacketDescription *descriptions) {
    PLMicCapture *capture = (__bridge PLMicCapture *)context;
    if (capture.cancelled) return;
    [capture enqueueBytes:buffer->mAudioData count:buffer->mAudioDataByteSize];
    AudioQueueEnqueueBuffer(queue, buffer, 0, NULL);
}
- (BOOL)start {
    if (self.cancelled) return NO;
    AVAudioSession *session = AVAudioSession.sharedInstance;
    _category = session.category; _mode = session.mode; _options = session.categoryOptions;
    // Keep streaming playback active while requesting the input route. Only restore
    // this category if it is still the category we installed.
    AVAudioSessionCategoryOptions options = AVAudioSessionCategoryOptionDefaultToSpeaker |
        AVAudioSessionCategoryOptionAllowBluetoothA2DP | AVAudioSessionCategoryOptionMixWithOthers;
#if __IPHONE_OS_VERSION_MAX_ALLOWED >= 260000
    options |= AVAudioSessionCategoryOptionAllowBluetoothHFP;
#else
    options |= AVAudioSessionCategoryOptionAllowBluetooth;
#endif
    if (![session setCategory:AVAudioSessionCategoryPlayAndRecord mode:AVAudioSessionModeDefault options:options error:nil]) {
        _category = nil; return NO;
    }
    if (![session setActive:YES error:nil]) return NO;
    AudioStreamBasicDescription format = {.mSampleRate = 16000, .mFormatID = kAudioFormatLinearPCM,
        .mFormatFlags = kAudioFormatFlagIsSignedInteger | kAudioFormatFlagIsPacked, .mBytesPerPacket = 2,
        .mFramesPerPacket = 1, .mBytesPerFrame = 2, .mChannelsPerFrame = 1, .mBitsPerChannel = 16};
    if (AudioQueueNewInput(&format, PLMicInput, (__bridge void *)self, NULL, NULL, 0, &_audio) != noErr) return NO;
    for (unsigned i = 0; i < 4; i++) {
        AudioQueueBufferRef buffer = NULL;
        if (AudioQueueAllocateBuffer(_audio, 640, &buffer) != noErr ||
            AudioQueueEnqueueBuffer(_audio, buffer, 0, NULL) != noErr) return NO;
    }
    return AudioQueueStart(_audio, NULL) == noErr;
}
- (NSData *)takeFrame {
    [_condition lock];
    NSDate *until = [NSDate dateWithTimeIntervalSinceNow:4];
    while (_pcm.length < 640 && !self.cancelled) if (![_condition waitUntilDate:until]) break;
    NSData *frame = nil;
    if (_pcm.length >= 640 && !self.cancelled) {
        frame = [_pcm subdataWithRange:NSMakeRange(0, 640)];
        [_pcm replaceBytesInRange:NSMakeRange(0, 640) withBytes:NULL length:0];
    }
    [_condition unlock];
    return frame;
}
- (void)stop {
    self.cancelled = YES;
    [self.probe cancel];
    [self.wire cancel];
    [_condition lock]; [_pcm setLength:0]; [_condition broadcast]; [_condition unlock];
    if (_audio) { AudioQueueStop(_audio, true); AudioQueueDispose(_audio, true); _audio = NULL; }
    AVAudioSession *session = AVAudioSession.sharedInstance;
    if (_category && [session.category isEqualToString:AVAudioSessionCategoryPlayAndRecord])
        [session setCategory:_category mode:_mode options:_options error:nil];
    _category = nil;
}
@end

@interface PLSessionMicrophone ()
@property(nonatomic, copy) NSString *detail;
@property(nonatomic, copy) void (^refresh)(void);
@end

@implementation PLSessionMicrophone {
    NSString *_address, *_lease;
    NSData *_certificate;
    uint16_t _port;
    PLMicCapture *_current;
    dispatch_queue_t _worker;
}
- (instancetype)initWithAddress:(NSString *)address port:(uint16_t)port certificate:(NSData *)cert lease:(NSString *)lease {
    if (!address.length || !port || !cert.length || ![[NSUUID alloc] initWithUUIDString:lease]) return nil;
    if ((self = [super init])) {
        _address = [address copy]; _port = port; _certificate = [cert copy]; _lease = [lease copy];
        _worker = dispatch_queue_create("labs.atipiu.piulink.microphone.frames", DISPATCH_QUEUE_SERIAL);
        _detail = @"共享本机麦克风";
        [NSNotificationCenter.defaultCenter addObserver:self selector:@selector(background:)
            name:UIApplicationDidEnterBackgroundNotification object:nil];
        [NSNotificationCenter.defaultCenter addObserver:self selector:@selector(interruption:)
            name:AVAudioSessionInterruptionNotification object:nil];
    }
    return self;
}
- (void)dealloc { [NSNotificationCenter.defaultCenter removeObserver:self]; }
- (BOOL)busy { return _current != nil; }
- (void)background:(NSNotification *)note { [self stop]; }
- (void)interruption:(NSNotification *)note {
    if ([note.userInfo[AVAudioSessionInterruptionTypeKey] unsignedIntegerValue] == AVAudioSessionInterruptionTypeBegan)
        [self background:note];
}
- (void)finish:(PLMicCapture *)capture message:(NSString *)message {
    if (capture != _current) return;
    [capture stop]; _current = nil; self.detail = message;
    if (self.refresh) self.refresh();
}
- (void)stop {
    if (![NSThread isMainThread]) { dispatch_async(dispatch_get_main_queue(), ^{ [self stop]; }); return; }
    if (_current) [self finish:_current message:@"共享本机麦克风"];
}
- (NSString *)hostHeader {
    return [_address containsString:@":"] ? [NSString stringWithFormat:@"[%@]:%u",_address,_port]
                                          : [NSString stringWithFormat:@"%@:%u",_address,_port];
}
- (NSArray *)backends:(PLMicWire *)wire {
    if (![wire open:_address port:_port certificate:_certificate]) return nil;
    NSData *body = [NSJSONSerialization dataWithJSONObject:@{@"sessionId":_lease, @"action":@"virtualMicrophoneUse", @"capabilitiesOnly":@YES} options:0 error:nil];
    NSString *head = [NSString stringWithFormat:@"POST /v1/displays/input-status HTTP/1.1\r\nHost: %@\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: %lu\r\n\r\n",[self hostHeader], (unsigned long)body.length];
    NSMutableData *request = [[head dataUsingEncoding:NSUTF8StringEncoding] mutableCopy];
    [request appendData:body];
    if (![wire write:request]) return nil;
    NSDictionary *headers = [wire headers:200];
    NSInteger size = [headers[@"content-length"] integerValue];
    if (size <= 0 || size > 8192) return nil;
    NSData *data = [wire read:size];
    NSDictionary *caps = data ? [NSJSONSerialization JSONObjectWithData:data options:0 error:nil] : nil;
    if (![caps isKindOfClass:NSDictionary.class] || ![caps[@"supported"] isEqual:@YES]) return nil;
    NSMutableArray *modes = [NSMutableArray arrayWithObject:@"auto"];
    NSArray *found = caps[@"backends"];
    if ([found isKindOfClass:NSArray.class]) for (NSString *mode in @[@"usbip",@"wasapi"]) if ([found containsObject:mode]) [modes addObject:mode];
    return modes;
}
- (NSString *)upgrade:(PLMicWire *)wire backend:(NSString *)backend {
    if (![wire open:_address port:_port certificate:_certificate]) return nil;
    NSString *selection = [backend isEqual:@"auto"] ? @"" : [NSString stringWithFormat:@"X-PiuLink-Microphone-Backend: %@\r\n", backend];
    NSString *request = [NSString stringWithFormat:@"GET /v1/microphone HTTP/1.1\r\nHost: %@\r\nConnection: Upgrade\r\nUpgrade: piulink-microphone-v1\r\nX-PiuLink-Session: %@\r\n%@\r\n", [self hostHeader], _lease, selection];
    if (![wire write:[request dataUsingEncoding:NSASCIIStringEncoding]]) return nil;
    NSDictionary *headers = [wire headers:101];
    if (![headers[@"upgrade"] isEqual:@"piulink-microphone-v1"] || ![[headers[@"connection"] lowercaseString] isEqual:@"upgrade"] ||
        (![backend isEqual:@"auto"] && ![headers[@"x-piulink-microphone-backend"] isEqual:backend])) return nil;
    NSData *name = [[NSData alloc] initWithBase64EncodedString:headers[@"x-piulink-input"] ?: @"" options:0];
    NSString *device = [[NSString alloc] initWithData:name encoding:NSUTF8StringEncoding];
    if (!device.length || device.length > 256 || [device rangeOfCharacterFromSet:NSCharacterSet.controlCharacterSet].location != NSNotFound) return nil;
    return device;
}
- (void)run:(PLMicCapture *)capture backend:(NSString *)backend {
    dispatch_async(_worker, ^{
        if (capture.cancelled) return;
        NSString *device = [self upgrade:capture.wire backend:backend];
        __block BOOL recording = NO;
        dispatch_sync(dispatch_get_main_queue(), ^{
            if (capture != self->_current || capture.cancelled) return;
            if (device && UIApplication.sharedApplication.applicationState != UIApplicationStateBackground &&
                AVAudioSession.sharedInstance.recordPermission == AVAudioSessionRecordPermissionGranted) recording = [capture start];
            if (!recording) [self finish:capture message:device ? @"无法启动录音，点按重试" : @"主机未接受所选麦克风，点按重试"];
        });
        if (!recording) return;
        unsigned untilAck = 1;
        BOOL first = YES;
        while (!capture.cancelled) {
            NSData *frame = [capture takeFrame];
            if (!frame || ![capture.wire write:frame]) break;
            if (--untilAck == 0) {
                NSData *ack = [capture.wire read:1];
                if (ack.length != 1 || *(const uint8_t *)ack.bytes != 1) break;
                if (first) {
                    first = NO;
                    dispatch_async(dispatch_get_main_queue(), ^{
                        if (capture == self->_current) {
                            self.detail = [NSString stringWithFormat:@"停止共享 · %@", device];
                            if (self.refresh) self.refresh();
                        }
                    });
                }
                untilAck = 5;
            }
        }
        dispatch_async(dispatch_get_main_queue(), ^{ [self finish:capture message:@"麦克风共享已结束，点按重试"]; });
    });
}
- (void)chooseFrom:(UIViewController *)owner source:(UIView *)source refresh:(void (^)(void))refresh {
    self.refresh = refresh;
    if (_current) { [self stop]; return; }
    PLMicCapture *capture = [PLMicCapture new]; _current = capture;
    self.detail = @"正在核对主机麦克风，点按取消";
    if (refresh) refresh();
    __weak UIViewController *presenter = owner;
    dispatch_async(_worker, ^{
        PLMicWire *probe = [PLMicWire new];
        capture.probe = probe;
        if (capture.cancelled) return;
        NSArray *backends = [self backends:probe];
        [probe cancel];
        capture.probe = nil;
        dispatch_async(dispatch_get_main_queue(), ^{
            UIViewController *vc = presenter;
            if (capture != self->_current) return;
            if (!backends.count || !vc.viewIfLoaded.window || vc.presentedViewController) {
                [self finish:capture message:@"主机未确认麦克风，点按重试"]; return;
            }
            NSDictionary *titles = @{@"auto":@"主机默认", @"wasapi":@"Windows 虚拟音频", @"usbip":@"USB/IP 麦克风"};
            UIAlertController *sheet = [UIAlertController alertControllerWithTitle:@"将本机麦克风共享给主机"
                message:@"停止共享或退出串流时将关闭录音。" preferredStyle:UIAlertControllerStyleAlert];
            for (NSString *mode in backends) {
                [sheet addAction:[UIAlertAction actionWithTitle:titles[mode] style:UIAlertActionStyleDefault handler:^(UIAlertAction *action) {
                    if (capture != self->_current) return;
                    [AVAudioSession.sharedInstance requestRecordPermission:^(BOOL granted) {
                        dispatch_async(dispatch_get_main_queue(), ^{
                            if (capture != self->_current) return;
                            if (!granted) { [self finish:capture message:@"麦克风权限已关闭，可在系统设置中开启"]; return; }
                            self.detail = @"等待主机确认音频，点按取消"; if (refresh) refresh();
                            [self run:capture backend:mode];
                        });
                    }];
                }]];
            }
            [sheet addAction:[UIAlertAction actionWithTitle:@"取消" style:UIAlertActionStyleCancel handler:^(UIAlertAction *action) { [self stop]; }]];
            [vc presentViewController:sheet animated:YES completion:nil];
        });
    });
}
@end
