#ifndef PL_SEND_FILE_H
#define PL_SEND_FILE_H

#import "PLAndroidTheme.h"
#import "PLMobileBridge.h"
#import "TemporaryHost.h"
#import "CryptoManager.h"
#import "Utils.h"
#import <objc/runtime.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>

typedef int (*PLFileTransferActive)(void *);
typedef void (*PLFileTransferProgress)(void *, uint64_t, uint64_t);
typedef uint16_t (^PLFileTunnelPort)(NSString *);
enum { PLFileSendSaved = 0, PLFileSendFailed = -1, PLFileSendUnconfirmed = -2 };

extern int pl_mobile_send_file(const char *, uint16_t, uint16_t, const uint8_t *, size_t,
    const uint8_t *, size_t, const uint8_t *, size_t, const char *, const char *,
    PLFileTransferActive, PLFileTransferProgress, void *, char **);
extern void pl_tunnel_free_string(char *);

@interface PLFileSendState : NSObject
@property (nonatomic, strong) NSProgress *progress;
@property (nonatomic, weak) UIAlertController *status;
@property (nonatomic, copy) PLFileTunnelPort fileTunnelPort;
@property (nonatomic, copy) NSString *hostID;
@property (nonatomic) uint16_t initialTunnelPort;
@end

@implementation PLFileSendState
@end

static int PLFileSendActive(void *opaque) {
    PLFileSendState *state = (__bridge PLFileSendState *)opaque;
    return !state.progress.isCancelled && (!state.initialTunnelPort ||
        (state.fileTunnelPort && state.fileTunnelPort(state.hostID) == state.initialTunnelPort));
}

static void PLFileSendProgress(void *opaque, uint64_t sent, uint64_t total) {
    PLFileSendState *state = (__bridge PLFileSendState *)opaque;
    state.progress.totalUnitCount = total;
    state.progress.completedUnitCount = sent;
    dispatch_async(dispatch_get_main_queue(), ^{
        if (state.progress.isCancelled || !state.status.presentingViewController) return;
        if (sent == total) {
            state.status.message = PLClientText(@"Waiting for the computer to confirm saving…", @"等待电脑确认保存…");
        } else {
            NSString *transfer = [NSByteCountFormatter stringFromByteCount:sent countStyle:NSByteCountFormatterCountStyleFile];
            NSString *size = [NSByteCountFormatter stringFromByteCount:total countStyle:NSByteCountFormatterCountStyleFile];
            state.status.message = [NSString stringWithFormat:@"%@ / %@", transfer, size];
        }
    });
}

static const char PLFilePickerDelegateKey = 0;

@interface PLFilePickerDelegate : NSObject <UIDocumentPickerDelegate>
@property (nonatomic, weak) UIViewController *owner;
@property (nonatomic, strong) TemporaryHost *host;
@property (nonatomic, copy) NSString *route;
@property (nonatomic, copy) NSString *hostID;
@property (nonatomic, copy) NSData *serverCertificate;
@property (nonatomic, copy) PLFileTunnelPort fileTunnelPort;
@property (nonatomic) uint16_t httpsPort;
@end

@implementation PLFilePickerDelegate
- (void)showMessage:(NSString *)title details:(NSString *)message {
    UIViewController *owner = self.owner;
    if (!owner.viewIfLoaded.window || owner.presentedViewController) return;
    UIAlertController *alert = [UIAlertController alertControllerWithTitle:title message:message
        preferredStyle:UIAlertControllerStyleAlert];
    [alert addAction:[UIAlertAction actionWithTitle:PLClientText(@"OK", @"确定")
        style:UIAlertActionStyleDefault handler:nil]];
    [owner presentViewController:alert animated:YES completion:nil];
}

- (void)sendURL:(NSURL *)url {
    if (!self.owner.viewIfLoaded.window) return;
    if (![self.hostID isEqualToString:self.host.uuid] || ![self.serverCertificate isEqualToData:self.host.serverCert] ||
        ![self.route isEqualToString:self.host.activeAddress] || self.httpsPort != self.host.httpsPort) {
        [self showMessage:PLClientText(@"Connection changed", @"主机连接已变化")
                  details:PLClientText(@"Select the file again after confirming the computer.", @"请重新确认电脑，再选择发送文件。")];
        return;
    }
    NSString *address = [Utils addressPortStringToAddress:self.route];
    NSString *normalized = [address.lowercaseString stringByTrimmingCharactersInSet:
        [NSCharacterSet characterSetWithCharactersInString:@"[]"]];
    BOOL loopback = [normalized isEqualToString:@"127.0.0.1"] || [normalized isEqualToString:@"::1"] ||
        [normalized isEqualToString:@"localhost"];
    PLFileSendState *state = [PLFileSendState new];
    state.progress = [NSProgress progressWithTotalUnitCount:0];
    state.hostID = self.hostID;
    state.fileTunnelPort = self.fileTunnelPort;
    state.initialTunnelPort = loopback && self.fileTunnelPort ? self.fileTunnelPort(self.hostID) : 0;
    if (loopback && !state.initialTunnelPort) {
        [self showMessage:PLClientText(@"File route unavailable", @"文件通道不可用")
                  details:PLClientText(@"Reconnect using the computer's invitation or local address.", @"请使用这台电脑的邀请或局域网地址重新连接。")];
        return;
    }
    NSString *title = PLClientText(@"Sending file", @"正在发送文件");
    UIAlertController *status = [UIAlertController alertControllerWithTitle:title
        message:PLClientText(@"Checking the paired computer…", @"正在验证已配对的电脑…") preferredStyle:UIAlertControllerStyleAlert];
    state.status = status;
    [status addAction:[UIAlertAction actionWithTitle:PLClientText(@"Cancel", @"取消")
        style:UIAlertActionStyleCancel handler:^(UIAlertAction *action) { [state.progress cancel]; }]];
    [self.owner presentViewController:status animated:YES completion:nil];
    NSString *deviceName = UIDevice.currentDevice.name;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        NSError *error = nil;
        NSData *certificate = [CryptoManager readCertFromFile];
        NSData *key = [CryptoManager readKeyFromFile];
        NSString *pin = MobileCertificatePin(self.serverCertificate, &error);
        uint16_t companionPort = pin && PLFileSendActive((__bridge void *)state)
            ? PLResolveCompanionPort(address, self.httpsPort, self.hostID, pin, certificate, key, &error) : 0;
        __block int transferResult = PLFileSendFailed;
        __block NSString *transferError = nil;
        if (companionPort && PLFileSendActive((__bridge void *)state)) {
            BOOL scoped = [url startAccessingSecurityScopedResource];
            @try {
                NSFileCoordinator *coordinator = [[NSFileCoordinator alloc] initWithFilePresenter:nil];
                [coordinator coordinateReadingItemAtURL:url options:0 error:&error byAccessor:^(NSURL *readableURL) {
                    if (!readableURL.isFileURL || !PLFileSendActive((__bridge void *)state)) return;
                    char *rawError = NULL;
                    transferResult = pl_mobile_send_file(address.UTF8String, companionPort, state.initialTunnelPort,
                        self.serverCertificate.bytes, self.serverCertificate.length, certificate.bytes, certificate.length,
                        key.bytes, key.length, deviceName.UTF8String, readableURL.fileSystemRepresentation,
                        PLFileSendActive, PLFileSendProgress, (__bridge void *)state, &rawError);
                    if (rawError) {
                        transferError = [NSString stringWithUTF8String:rawError];
                        pl_tunnel_free_string(rawError);
                    }
                }];
            } @finally {
                if (scoped) [url stopAccessingSecurityScopedResource];
            }
        }
        dispatch_async(dispatch_get_main_queue(), ^{
            void (^finish)(void) = ^{
                if (transferResult == PLFileSendSaved) {
                    [self showMessage:PLClientText(@"File saved", @"文件已保存")
                              details:PLClientText(@"The paired computer confirmed saving the file.", @"已配对的电脑已确认保存文件。")];
                } else if (transferResult == PLFileSendUnconfirmed) {
                    [self showMessage:PLClientText(@"Save not confirmed", @"尚未确认保存")
                              details:PLClientText(@"Check the computer's Downloads folder before retrying.",
                                                   @"重试前请查看电脑的下载文件夹。")];
                } else if (!state.progress.isCancelled) {
                    [self showMessage:PLClientText(@"Could not send file", @"发送文件失败")
                              details:transferError ?: error.localizedDescription ?:
                                  PLClientText(@"The paired file receiver is unavailable.", @"已配对的文件接收端不可用。")];
                }
            };
            id<UIViewControllerTransitionCoordinator> transition = status.transitionCoordinator;
            if (status.isBeingDismissed && [transition animateAlongsideTransition:nil
                completion:^(__unused id<UIViewControllerTransitionCoordinatorContext> context) { finish(); }]) return;
            if (status.presentingViewController) [status dismissViewControllerAnimated:YES completion:finish];
            else finish();
        });
    });
}

- (void)documentPicker:(UIDocumentPickerViewController *)controller didPickDocumentsAtURLs:(NSArray<NSURL *> *)urls {
    NSURL *url = urls.firstObject;
    void (^begin)(void) = ^{
        if (url) [self sendURL:url];
        if (self.owner) objc_setAssociatedObject(self.owner, &PLFilePickerDelegateKey, nil, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    };
    if (controller.presentingViewController) [controller dismissViewControllerAnimated:YES completion:begin];
    else begin();
}

- (void)documentPickerWasCancelled:(UIDocumentPickerViewController *)controller {
    if (self.owner) objc_setAssociatedObject(self.owner, &PLFilePickerDelegateKey, nil, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
}
@end

static inline void PLPresentSendFile(UIViewController *owner, TemporaryHost *host, UIView *source,
    PLFileTunnelPort tunnelPort) {
    if (!owner.viewIfLoaded.window || owner.presentedViewController || !host.uuid.length ||
        host.state != StateOnline || host.pairState != PairStatePaired ||
        !host.activeAddress.length || !host.serverCert.length) return;
    PLFilePickerDelegate *delegate = [PLFilePickerDelegate new];
    delegate.owner = owner;
    delegate.host = host;
    delegate.hostID = host.uuid;
    delegate.route = host.activeAddress;
    delegate.httpsPort = host.httpsPort;
    delegate.serverCertificate = host.serverCert;
    delegate.fileTunnelPort = tunnelPort;
    objc_setAssociatedObject(owner, &PLFilePickerDelegateKey, delegate, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    UIDocumentPickerViewController *picker = [[UIDocumentPickerViewController alloc]
        initForOpeningContentTypes:@[UTTypeData] asCopy:NO];
    picker.delegate = delegate;
    picker.allowsMultipleSelection = NO;
    picker.popoverPresentationController.sourceView = source ?: owner.view;
    picker.popoverPresentationController.sourceRect = (source ?: owner.view).bounds;
    [owner presentViewController:picker animated:YES completion:nil];
}

#endif
