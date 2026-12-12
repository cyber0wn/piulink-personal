#import "PLInviteScanner.h"
#import "PLAndroidTheme.h"
#import "PLMobileBridge.h"
#import "PLDeviceAccess.h"
#import "Utility/Utils.h"
@import AVFoundation;
@import ImageIO;
@import PhotosUI;
@import UniformTypeIdentifiers;
@import Vision;

static NSString *PLConnectionFromQRCode(NSString *text) {
    NSString *link = [text stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet];
    if (!link.length || link.length > 2048) return nil;
    // Parse the URL before the fragment. The Rust invitation parser validates
    // the original fragment, including brackets in explicit IPv6 endpoints.
    if ([PLDeviceAccess isPresentationLink:link]) return link;
    NSRange fragment = [link rangeOfString:@"#"];
    if (fragment.location == NSNotFound) {
        NSCharacterSet *invalid = [NSCharacterSet characterSetWithCharactersInString:
            @"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789.:[]-%_"].invertedSet;
        return link.length <= 512 && [link rangeOfCharacterFromSet:invalid].location == NSNotFound &&
            [Utils gameStreamRoutesForAddress:link preferLegacy:NO].count ? link : nil;
    }
    NSURLComponents *url = [NSURLComponents componentsWithString:[link substringToIndex:fragment.location]];
    if (![url.scheme isEqualToString:@"https"] || !url.host.length ||
        url.user || url.password || url.query || ![url.percentEncodedPath isEqualToString:@"/piulink/join"]) {
        return nil;
    }
    return MobileParseAccessInvite(link, nil).hostID.length ? link : nil;
}

static NSOrderedSet<NSString *> *PLReadGalleryInvitations(NSURL *url) {
    if (!url.isFileURL) return [NSOrderedSet orderedSet];
    CGImageSourceRef source = CGImageSourceCreateWithURL((__bridge CFURLRef)url, NULL);
    if (!source) return [NSOrderedSet orderedSet];

    NSDictionary *options = @{
        (__bridge NSString *)kCGImageSourceCreateThumbnailFromImageAlways: @YES,
        (__bridge NSString *)kCGImageSourceCreateThumbnailWithTransform: @YES,
        (__bridge NSString *)kCGImageSourceThumbnailMaxPixelSize: @2048,
    };
    CGImageRef thumbnail = CGImageSourceCreateThumbnailAtIndex(source, 0, (__bridge CFDictionaryRef)options);
    CFRelease(source);
    if (!thumbnail) return [NSOrderedSet orderedSet];

    VNDetectBarcodesRequest *request = [VNDetectBarcodesRequest new];
    request.symbologies = @[VNBarcodeSymbologyQR];
    VNImageRequestHandler *handler = [[VNImageRequestHandler alloc] initWithCGImage:thumbnail options:@{}];
    BOOL scanned = [handler performRequests:@[request] error:NULL];
    CGImageRelease(thumbnail);
    NSMutableOrderedSet<NSString *> *invitations = [NSMutableOrderedSet orderedSet];
    if (scanned) {
        for (VNBarcodeObservation *code in request.results) {
            NSString *invitation = PLConnectionFromQRCode(code.payloadStringValue);
            if (invitation) [invitations addObject:invitation];
        }
    }
    return invitations;
}

@interface PLInviteScanner () <AVCaptureMetadataOutputObjectsDelegate, PHPickerViewControllerDelegate>
@property (atomic) BOOL captureRequested;
@end

@implementation PLInviteScanner {
    void (^_result)(NSString *, BOOL);
    dispatch_queue_t _cameraQueue;
    AVCaptureSession *_session;
    AVCaptureVideoPreviewLayer *_preview;
    AVCaptureMetadataOutput *_metadataOutput;
    UILabel *_message;
    UIButton *_galleryButton, *_settingsButton;
    BOOL _scannerVisible;
    BOOL _requestedCamera;
    BOOL _galleryActive;
    BOOL _finished;
}

- (instancetype)initWithResult:(void (^)(NSString *, BOOL))result {
    self = [super initWithNibName:nil bundle:nil];
    if (self) {
        _result = [result copy];
        _session = [AVCaptureSession new];
        _cameraQueue = dispatch_queue_create("labs.atipiu.piulink.invite-camera", DISPATCH_QUEUE_SERIAL);
        self.modalPresentationStyle = UIModalPresentationFullScreen;
    }
    return self;
}

- (void)viewDidLoad {
    [super viewDidLoad];
    self.view.backgroundColor = UIColor.blackColor;
    _preview = [AVCaptureVideoPreviewLayer layerWithSession:_session];
    _preview.videoGravity = AVLayerVideoGravityResizeAspectFill;
    [self.view.layer addSublayer:_preview];

    UIButton *close = PLClientButton(PLClientText(@"Cancel", @"取消"), @"xmark", NO);
    close.accessibilityIdentifier = @"piulink.invite.scan.cancel";
    [close addTarget:self action:@selector(cancel) forControlEvents:UIControlEventTouchUpInside];
    UIButton *paste = PLClientButton(PLClientText(@"Paste Invitation", @"粘贴邀请"), @"doc.on.clipboard", NO);
    paste.accessibilityIdentifier = @"piulink.invite.scan.paste";
    [paste addTarget:self action:@selector(paste) forControlEvents:UIControlEventTouchUpInside];
    _galleryButton = PLClientButton(PLClientText(@"Choose QR Photo", @"从相册识别二维码"), @"photo", NO);
    _galleryButton.accessibilityIdentifier = @"piulink.invite.scan.gallery";
    [_galleryButton addTarget:self action:@selector(openGallery) forControlEvents:UIControlEventTouchUpInside];
    _settingsButton = PLClientButton(PLClientText(@"Open Settings", @"打开系统设置"), @"gearshape", NO);
    _settingsButton.accessibilityIdentifier = @"piulink.invite.scan.settings";
    _settingsButton.hidden = YES;
    [_settingsButton addTarget:self action:@selector(openCameraSettings) forControlEvents:UIControlEventTouchUpInside];

    _message = [UILabel new];
    _message.accessibilityIdentifier = @"piulink.invite.scan.status";
    _message.textColor = UIColor.whiteColor;
    _message.backgroundColor = [UIColor.blackColor colorWithAlphaComponent:0.8];
    _message.font = [UIFont preferredFontForTextStyle:UIFontTextStyleBody];
    _message.adjustsFontForContentSizeCategory = YES;
    _message.textAlignment = NSTextAlignmentCenter;
    _message.numberOfLines = 0;
    _message.text = PLClientText(@"Point the camera at a host invitation or address QR code.",
                                @"将摄像头对准主机邀请或地址二维码。");

    UILayoutGuide *safe = self.view.safeAreaLayoutGuide;
    UIStackView *actions = [[UIStackView alloc] initWithArrangedSubviews:@[_settingsButton, _galleryButton]];
    actions.axis = UILayoutConstraintAxisVertical;
    actions.alignment = UIStackViewAlignmentCenter;
    actions.spacing = 8;
    for (UIView *view in @[close, paste, _message, actions]) {
        view.translatesAutoresizingMaskIntoConstraints = NO;
        [self.view addSubview:view];
    }
    [NSLayoutConstraint activateConstraints:@[
        [close.leadingAnchor constraintEqualToAnchor:safe.leadingAnchor constant:12],
        [close.topAnchor constraintEqualToAnchor:safe.topAnchor constant:8],
        [paste.trailingAnchor constraintEqualToAnchor:safe.trailingAnchor constant:-12],
        [paste.topAnchor constraintEqualToAnchor:close.topAnchor],
        [_message.leadingAnchor constraintEqualToAnchor:safe.leadingAnchor constant:16],
        [_message.trailingAnchor constraintEqualToAnchor:safe.trailingAnchor constant:-16],
        [_message.bottomAnchor constraintEqualToAnchor:actions.topAnchor constant:-12],
        [actions.centerXAnchor constraintEqualToAnchor:safe.centerXAnchor],
        [actions.leadingAnchor constraintGreaterThanOrEqualToAnchor:safe.leadingAnchor constant:12],
        [actions.trailingAnchor constraintLessThanOrEqualToAnchor:safe.trailingAnchor constant:-12],
        [actions.bottomAnchor constraintEqualToAnchor:safe.bottomAnchor constant:-12],
    ]];

    [[NSNotificationCenter defaultCenter] addObserver:self selector:@selector(cameraFailed:)
        name:AVCaptureSessionRuntimeErrorNotification object:_session];
    [[NSNotificationCenter defaultCenter] addObserver:self selector:@selector(cameraAvailableAgain:)
        name:AVCaptureSessionInterruptionEndedNotification object:_session];
    [[NSNotificationCenter defaultCenter] addObserver:self selector:@selector(cameraAvailableAgain:)
        name:UIApplicationDidBecomeActiveNotification object:nil];
}

- (void)viewDidLayoutSubviews {
    [super viewDidLayoutSubviews];
    _preview.frame = self.view.bounds;
    AVCaptureConnection *connection = _preview.connection;
    if (!connection.isVideoOrientationSupported) return;

    switch (self.view.window.windowScene.interfaceOrientation) {
        case UIInterfaceOrientationLandscapeLeft:
            connection.videoOrientation = AVCaptureVideoOrientationLandscapeLeft;
            break;
        case UIInterfaceOrientationLandscapeRight:
            connection.videoOrientation = AVCaptureVideoOrientationLandscapeRight;
            break;
        case UIInterfaceOrientationPortraitUpsideDown:
            connection.videoOrientation = AVCaptureVideoOrientationPortraitUpsideDown;
            break;
        default:
            connection.videoOrientation = AVCaptureVideoOrientationPortrait;
            break;
    }
}

- (void)viewDidAppear:(BOOL)animated {
    [super viewDidAppear:animated];
    _scannerVisible = YES;
    [self updateCameraAuthorization];
}

- (void)viewWillDisappear:(BOOL)animated {
    [super viewWillDisappear:animated];
    _scannerVisible = NO;
    [self stopCamera];
}

- (void)cameraAvailableAgain:(NSNotification *)notification {
    dispatch_async(dispatch_get_main_queue(), ^{ [self updateCameraAuthorization]; });
}

- (void)updateCameraAuthorization {
    if (!_scannerVisible || _galleryActive || _finished) return;
    AVAuthorizationStatus status = [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeVideo];
    _settingsButton.hidden = status != AVAuthorizationStatusDenied;
    if (status == AVAuthorizationStatusAuthorized) {
        [self startCamera];
    } else if (status == AVAuthorizationStatusNotDetermined && !_requestedCamera) {
        _requestedCamera = YES;
        __weak typeof(self) weakSelf = self;
        [AVCaptureDevice requestAccessForMediaType:AVMediaTypeVideo completionHandler:^(__unused BOOL allowed) {
            dispatch_async(dispatch_get_main_queue(), ^{ [weakSelf updateCameraAuthorization]; });
        }];
    } else if (status == AVAuthorizationStatusDenied || status == AVAuthorizationStatusRestricted) {
        [self showMessage:PLClientText(@"Camera access is off. Choose a QR photo or paste the invitation.",
                                      @"摄像头权限未开启。可以从相册识别二维码，或粘贴邀请。")];
    }
}

- (void)openCameraSettings {
    NSURL *settings = [NSURL URLWithString:UIApplicationOpenSettingsURLString];
    if (settings) [UIApplication.sharedApplication openURL:settings options:@{} completionHandler:nil];
}

- (void)stopCamera {
    self.captureRequested = NO;
    AVCaptureSession *session = _session;
    dispatch_async(_cameraQueue, ^{ if (session.isRunning) [session stopRunning]; });
}

- (void)startCamera {
    if (!_scannerVisible || _finished || _galleryActive || !self.viewIfLoaded.window) return;
    self.captureRequested = YES;

    AVCaptureSession *session = _session;
    __weak typeof(self) weakSelf = self;
    dispatch_async(_cameraQueue, ^{
        PLInviteScanner *owner = weakSelf;
        if (!owner.captureRequested) return;
        if (!owner->_metadataOutput) {
            AVCaptureDevice *camera = [AVCaptureDevice defaultDeviceWithDeviceType:AVCaptureDeviceTypeBuiltInWideAngleCamera
                                                                        mediaType:AVMediaTypeVideo position:AVCaptureDevicePositionBack];
            if (!camera) camera = [AVCaptureDevice defaultDeviceWithMediaType:AVMediaTypeVideo];
            AVCaptureDeviceInput *input = camera ? [AVCaptureDeviceInput deviceInputWithDevice:camera error:nil] : nil;
            AVCaptureMetadataOutput *output = [AVCaptureMetadataOutput new];
            [session beginConfiguration];
            if (input && [session canAddInput:input]) {
                if ([session canSetSessionPreset:AVCaptureSessionPresetHigh]) session.sessionPreset = AVCaptureSessionPresetHigh;
                [session addInput:input];
                if ([session canAddOutput:output]) {
                    [session addOutput:output];
                    owner->_metadataOutput = output;
                } else {
                    [session removeInput:input];
                }
            }
            [session commitConfiguration];
        }

        AVCaptureMetadataOutput *output = owner->_metadataOutput;
        if (!owner.captureRequested) return;
        if (output && !session.isRunning) [session startRunning];
        if (!owner.captureRequested) {
            if (session.isRunning) [session stopRunning];
            return;
        }
        // AVFoundation supplies formats from the committed input connection.
        BOOL qrAvailable = session.isRunning && [output.availableMetadataObjectTypes containsObject:AVMetadataObjectTypeQRCode];
        if (qrAvailable) {
            [output setMetadataObjectsDelegate:owner queue:dispatch_get_main_queue()];
            output.metadataObjectTypes = @[AVMetadataObjectTypeQRCode];
        }
        dispatch_async(dispatch_get_main_queue(), ^{
            PLInviteScanner *scanner = weakSelf;
            if (!scanner.captureRequested) return;
            if (session.isRunning) [scanner.viewIfLoaded setNeedsLayout];
            if (!qrAvailable) [scanner showCameraUnavailable];
            else [scanner showMessage:PLClientText(@"Point the camera at a host invitation or address QR code.",
                                                   @"将摄像头对准主机邀请或地址二维码。")];
        });
    });
}

- (void)cameraFailed:(NSNotification *)notification {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (self.captureRequested) [self showCameraUnavailable];
    });
}

- (void)showCameraUnavailable {
    [self showMessage:PLClientText(@"Camera scanning is unavailable. Choose a QR photo or paste the invitation.",
                                  @"摄像头扫码不可用。请从相册识别二维码，或粘贴邀请。")];
}

- (void)showMessage:(NSString *)message {
    if (_finished || !self.viewIfLoaded.window || [_message.text isEqualToString:message]) return;
    _message.text = message;
    UIAccessibilityPostNotification(UIAccessibilityAnnouncementNotification, message);
}

- (void)captureOutput:(AVCaptureOutput *)output didOutputMetadataObjects:(NSArray<__kindof AVMetadataObject *> *)objects
       fromConnection:(AVCaptureConnection *)connection {
    if (_finished || _galleryActive || !self.viewIfLoaded.window) return;

    for (AVMetadataMachineReadableCodeObject *object in objects) {
        if (![object.type isEqualToString:AVMetadataObjectTypeQRCode]) continue;
        NSString *invitation = PLConnectionFromQRCode(object.stringValue);
        if (invitation) {
            [self finish:invitation paste:NO];
            return;
        }
        [self showMessage:PLClientText(@"This QR code does not contain a valid host invitation or address.",
                                      @"此二维码没有有效的主机邀请或地址。")];
    }
}

- (void)openGallery {
    if (_finished || _galleryActive) return;
    _galleryActive = YES;
    [self stopCamera];
    _galleryButton.enabled = NO;
    PHPickerConfiguration *configuration = [PHPickerConfiguration new];
    configuration.filter = PHPickerFilter.imagesFilter;
    configuration.selectionLimit = 1;
    PHPickerViewController *picker = [[PHPickerViewController alloc] initWithConfiguration:configuration];
    picker.delegate = self;
    picker.modalPresentationStyle = UIModalPresentationFullScreen;
    [self presentViewController:picker animated:YES completion:nil];
}

- (void)picker:(PHPickerViewController *)picker didFinishPicking:(NSArray<PHPickerResult *> *)results {
    NSItemProvider *item = results.firstObject.itemProvider;
    [picker dismissViewControllerAnimated:YES completion:^{
        if (self->_finished) return;
        if (!item) {
            [self finishGallery:nil message:nil];
            return;
        }
        [self showMessage:PLClientText(@"Reading the photo…", @"正在识别照片…")];
        __weak typeof(self) weakSelf = self;
        [item loadFileRepresentationForTypeIdentifier:UTTypeImage.identifier completionHandler:^(NSURL *url, NSError *error) {
            // The provider removes the temporary file as soon as this callback returns.
            NSOrderedSet<NSString *> *invitations = PLReadGalleryInvitations(url);
            dispatch_async(dispatch_get_main_queue(), ^{
                if (invitations.count == 1) {
                    [weakSelf finishGallery:invitations.firstObject message:nil];
                } else if (invitations.count > 1) {
                    [weakSelf finishGallery:nil message:PLClientText(@"Choose a photo with just one host QR code.",
                                                                    @"请选择只含一个主机二维码的照片。")];
                } else {
                    [weakSelf finishGallery:nil message:PLClientText(@"No valid host QR code was found in that photo.",
                                                                    @"照片中没有找到有效的主机二维码。")];
                }
            });
        }];
    }];
}

- (void)finishGallery:(NSString *)invitation message:(NSString *)message {
    _galleryActive = NO;
    _galleryButton.enabled = YES;
    if (_finished) return;
    if (invitation) {
        [self finish:invitation paste:NO];
        return;
    }
    if (message) [self showMessage:message];
    [self updateCameraAuthorization];
}

- (void)cancel { [self finish:nil paste:NO]; }
- (void)paste { [self finish:nil paste:YES]; }

- (void)finish:(NSString *)invitation paste:(BOOL)paste {
    if (_finished) return;
    _finished = YES;
    [self stopCamera];
    void (^result)(NSString *, BOOL) = _result;
    _result = nil;
    [self dismissViewControllerAnimated:YES completion:^{ result(invitation, paste); }];
}

@end
