#import "PLAndroidTheme.h"

static const CGFloat PLHomeWorkspaceWidth = 860;

static inline UIColor *PLHomeAlphaColor(uint32_t light, uint32_t dark) {
    return [UIColor colorWithDynamicProvider:^UIColor *(UITraitCollection *traits) {
        uint32_t argb = traits.userInterfaceStyle == UIUserInterfaceStyleDark ? dark : light;
        return [UIColor colorWithRed:((argb >> 16) & 255) / 255.0
                               green:((argb >> 8) & 255) / 255.0
                                blue:(argb & 255) / 255.0 alpha:(argb >> 24) / 255.0];
    }];
}

static inline UIColor *PLHomeRim(void) { return PLHomeAlphaColor(0xB8FFFFFF, 0xFF485D64); }
static inline UIColor *PLHomeSubtleRim(void) { return PLHomeAlphaColor(0x303D5964, 0xFF3A5058); }
static inline UIColor *PLHomePearl(void) { return PLClientAccent(); }
static inline UIColor *PLHomePearlInk(void) { return PLClientOnAccent(); }
static inline UIColor *PLHomeTitaniumFill(void) { return PLAndroidColor(0xECF4F1, 0x2C3F47); }
static inline UIColor *PLHomeQuietInk(void) { return PLAndroidColor(0x52646C, 0xAABFC3); }

static inline UILabel *PLHomeLabel(NSString *text, CGFloat size, UIFontWeight weight, UIFontTextStyle style) {
    UILabel *label = [UILabel new];
    label.text = text;
    label.textColor = PLClientInk();
    label.font = [[UIFontMetrics metricsForTextStyle:style]
        scaledFontForFont:[UIFont systemFontOfSize:size weight:weight]];
    label.adjustsFontForContentSizeCategory = YES;
    return label;
}

static inline UIButton *PLHomeButton(NSString *title, NSString *symbol, BOOL primary, BOOL iconOnly) {
    UIButtonConfiguration *config = UIButtonConfiguration.filledButtonConfiguration;
    config.title = title;
    config.image = symbol.length ? [UIImage systemImageNamed:symbol] : nil;
    config.preferredSymbolConfigurationForImage =
        [UIImageSymbolConfiguration configurationWithPointSize:iconOnly ? 20 : 15 weight:UIImageSymbolWeightMedium];
    config.imagePadding = primary ? 9 : 7;
    config.cornerStyle = UIButtonConfigurationCornerStyleCapsule;
    config.baseBackgroundColor = primary ? PLHomePearl() : PLHomeTitaniumFill();
    config.baseForegroundColor = primary ? PLHomePearlInk() : PLClientInk();
    config.contentInsets = iconOnly ? NSDirectionalEdgeInsetsMake(0, 0, 0, 0) :
        NSDirectionalEdgeInsetsMake(8, primary ? 18 : 13, 8, primary ? 18 : 13);
    UIBackgroundConfiguration *background = config.background;
    background.strokeColor = primary ? PLHomeAlphaColor(0xFF53727C, 0x76FFFFFF) : PLHomeSubtleRim();
    background.strokeWidth = 1;
    if (iconOnly) background.backgroundInsets = NSDirectionalEdgeInsetsMake(2, 2, 2, 2);
    config.background = background;
    if (!iconOnly) {
        config.titleTextAttributesTransformer = ^NSDictionary *(NSDictionary *attributes) {
            NSMutableDictionary *text = attributes.mutableCopy;
            UIFont *font = [UIFont systemFontOfSize:primary ? 15 : 13.5 weight:UIFontWeightSemibold];
            text[NSFontAttributeName] = [[UIFontMetrics metricsForTextStyle:UIFontTextStyleSubheadline] scaledFontForFont:font];
            return text;
        };
    }
    UIButton *button = [UIButton buttonWithConfiguration:config primaryAction:nil];
    [button.heightAnchor constraintGreaterThanOrEqualToConstant:iconOnly ? 44 : (primary ? 50 : 44)].active = YES;
    button.titleLabel.numberOfLines = 0;
    return button;
}

@interface PLHomeMatteBackdrop : UIView
- (void)refreshAppearance;
@end

@interface PLHomeArtwork : UIView
@end

@interface PLMatteSheet : UIViewController
- (instancetype)initWithTitle:(NSString *)title content:(NSArray<UIView *> *)content;
@end

static inline UIButton *PLCommunityButton(NSString *title, NSString *symbol, NSString *address) {
    UIButton *button = PLHomeButton(title, symbol, NO, NO);
    [button addAction:[UIAction actionWithHandler:^(__unused UIAction *action) {
        [UIApplication.sharedApplication openURL:[NSURL URLWithString:address] options:@{} completionHandler:nil];
    }] forControlEvents:UIControlEventTouchUpInside];
    return button;
}

static NSString * const PLCommunityGitHub = @"https://github.com/ATIpiu/PiuLink-Community";
static NSString * const PLCommunityFeedback = @"https://blog.atipiu.org/community/";
static NSString * const PLCommunityBilibili = @"https://space.bilibili.com/113593166";

static inline void PLPresentAbout(UIViewController *presenter) {
    NSString *version = [NSBundle.mainBundle objectForInfoDictionaryKey:@"CFBundleShortVersionString"] ?: @"";
    UILabel *name = PLHomeLabel(@"PiuLink", 28, UIFontWeightSemibold, UIFontTextStyleTitle1);
    UILabel *detail = PLHomeLabel([NSString stringWithFormat:@"v%@ · ATIPiu Labs", version],
        14, UIFontWeightMedium, UIFontTextStyleSubheadline);
    detail.textColor = PLClientMuted();
    PLMatteSheet *sheet = [[PLMatteSheet alloc] initWithTitle:PLClientText(@"About PiuLink", @"关于 PiuLink") content:@[
        name, detail,
        PLCommunityButton(PLClientText(@"Open source on GitHub", @"GitHub 开源主页"), @"star", PLCommunityGitHub),
        PLCommunityButton(PLClientText(@"Feedback and QQ community", @"BUG 反馈与 QQ 交流群"), @"bubble.left", PLCommunityFeedback),
        PLCommunityButton(PLClientText(@"Report a GitHub issue", @"提交 GitHub Issue"), @"exclamationmark.bubble", @"https://github.com/ATIpiu/PiuLink-Community/issues/new/choose"),
        PLCommunityButton(PLClientText(@"Blog", @"个人博客"), @"link", @"https://blog.atipiu.org/"),
        PLCommunityButton(PLClientText(@"Bilibili", @"哔哩哔哩"), @"play.rectangle", PLCommunityBilibili),
        PLCommunityButton(PLClientText(@"Xiaohongshu", @"小红书"), @"link", @"https://www.xiaohongshu.com/user/profile/63610722000000001f01b8ac"),
        PLCommunityButton(PLClientText(@"Douyin", @"抖音"), @"link", @"https://www.douyin.com/user/MS4wLjABAAAAd4xTU3Y2zf-oWyxOcxvolhVusGsPYqmAVfRIlDwt38hJ6WEefz0eEJCE34MAHEtr")
    ]];
    sheet.view.accessibilityIdentifier = @"piulink.about";
    [presenter presentViewController:sheet animated:!PLMatteReducedMotion() completion:nil];
}

@interface PLHomeCoverImageView : UIImageView
@end

@interface PLHomeCard : UIStackView
@property (nonatomic) BOOL available;
@property (nonatomic) BOOL plain;
@property (nonatomic) BOOL emphasized;
- (void)configureSurface;
@end

@interface PLHomeTab : UIControl
- (instancetype)initWithTitle:(NSString *)title symbol:(NSString *)symbol;
- (void)useAccessibilityLayout:(BOOL)accessibility;
@end

#if defined(PL_ANDROID_HOME_IMPLEMENTATION)
@implementation PLHomeMatteBackdrop {
    NSArray<CAGradientLayer *> *_folds;
    UIVisualEffectView *_glass;
}

+ (Class)layerClass { return CAGradientLayer.class; }

- (instancetype)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (!self) return nil;
    self.userInteractionEnabled = NO;
    self.clipsToBounds = YES;
    NSMutableArray<CAGradientLayer *> *folds = [NSMutableArray array];
    for (NSUInteger index = 0; index < 3; ++index) {
        CAGradientLayer *fold = [CAGradientLayer layer];
        fold.startPoint = CGPointZero;
        fold.endPoint = CGPointMake(1, 1);
        [self.layer addSublayer:fold];
        [folds addObject:fold];
    }
    _folds = [folds copy];
    _glass = [[UIVisualEffectView alloc] initWithEffect:[UIBlurEffect effectWithStyle:UIBlurEffectStyleSystemUltraThinMaterial]];
    _glass.alpha = 0.32;
    _glass.frame = self.bounds;
    _glass.autoresizingMask = UIViewAutoresizingFlexibleWidth | UIViewAutoresizingFlexibleHeight;
    [self addSubview:_glass];
    [self refreshAppearance];
    [NSNotificationCenter.defaultCenter addObserver:self selector:@selector(refreshAppearance)
        name:UIAccessibilityReduceTransparencyStatusDidChangeNotification object:nil];
    return self;
}

- (void)layoutSubviews {
    [super layoutSubviews];
    CGFloat width = CGRectGetWidth(self.bounds), height = CGRectGetHeight(self.bounds);
    if (width < 1 || height < 1) return;
    CGRect frames[] = {
        CGRectMake(-0.72 * width, 0.03 * height, 1.13 * width, 1.50 * height),
        CGRectMake(0.16 * width, -1.09 * height, 1.31 * width, 1.54 * height),
        CGRectMake(0.44 * width, 0.76 * height, 1.25 * width, 1.12 * height)
    };
    CGFloat angles[] = {-24, 17, -16};
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    for (NSUInteger index = 0; index < _folds.count; ++index) {
        CAGradientLayer *fold = _folds[index];
        CGRect frame = frames[index];
        fold.bounds = (CGRect){CGPointZero, frame.size};
        fold.position = CGPointMake(CGRectGetMidX(frame), CGRectGetMidY(frame));
        fold.cornerRadius = MIN(frame.size.width, frame.size.height) * 0.49;
        fold.transform = CATransform3DMakeRotation(angles[index] * M_PI / 180, 0, 0, 1);
    }
    [CATransaction commit];
}

- (NSArray<id> *)resolvedColors:(NSArray<UIColor *> *)colors {
    NSMutableArray<id> *resolved = [NSMutableArray arrayWithCapacity:colors.count];
    for (UIColor *color in colors) {
        [resolved addObject:(__bridge id)[color resolvedColorWithTraitCollection:self.traitCollection].CGColor];
    }
    return resolved;
}

- (void)refreshAppearance {
    CAGradientLayer *gradient = (CAGradientLayer *)self.layer;
    gradient.startPoint = CGPointMake(0, 0);
    gradient.endPoint = CGPointMake(1, 1);
    gradient.locations = @[@0, @0.48, @1];
    BOOL solid = PLMatteSolid();
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    if (solid) {
        gradient.colors = [self resolvedColors:@[PLClientCanvas(), PLClientCanvas(), PLClientCanvas()]];
    } else {
        gradient.colors = [self resolvedColors:@[
            PLAndroidColor(0xC5D4D8, 0x253942), PLAndroidColor(0xECEBE4, 0x263235),
            PLAndroidColor(0xA7B9BD, 0x17272E)
        ]];
        _folds[0].colors = [self resolvedColors:@[
            PLAndroidColor(0x385B66, 0x1D3944), PLAndroidColor(0x8AA6AD, 0x34525B), PLAndroidColor(0xAFC6CC, 0x476770)
        ]];
        _folds[1].colors = [self resolvedColors:@[
            PLAndroidColor(0xEDE9E2, 0x273840), PLAndroidColor(0xF6F3ED, 0x293A40), PLAndroidColor(0xC4C3BA, 0x2D4147)
        ]];
        _folds[2].colors = [self resolvedColors:@[
            PLAndroidColor(0xC1B5A7, 0x283937), PLAndroidColor(0xE4DCD0, 0x354743), PLAndroidColor(0xF4EEE6, 0x465650)
        ]];
    }
    for (CALayer *fold in _folds) fold.hidden = solid;
    [CATransaction commit];
    _glass.hidden = solid;
}

- (void)traitCollectionDidChange:(UITraitCollection *)previous {
    [super traitCollectionDidChange:previous];
    if ([self.traitCollection hasDifferentColorAppearanceComparedToTraitCollection:previous]) [self refreshAppearance];
}
@end

@implementation PLMatteSheet {
    NSArray<UIView *> *_content;
}
- (instancetype)initWithTitle:(NSString *)title content:(NSArray<UIView *> *)content {
    self = [super initWithNibName:nil bundle:nil];
    if (self) {
        self.title = title;
        _content = content;
        self.modalPresentationStyle = UIModalPresentationOverFullScreen;
        self.modalTransitionStyle = UIModalTransitionStyleCrossDissolve;
    }
    return self;
}
- (void)viewDidLoad {
    [super viewDidLoad];
    self.view.accessibilityViewIsModal = YES;
    self.view.backgroundColor = [UIColor colorWithWhite:0.08 alpha:0.22];
    if (!PLMatteSolid()) {
        UIVisualEffectView *frost = [[UIVisualEffectView alloc] initWithEffect:
            [UIBlurEffect effectWithStyle:UIBlurEffectStyleSystemMaterial]];
        frost.frame = self.view.bounds;
        frost.autoresizingMask = UIViewAutoresizingFlexibleWidth | UIViewAutoresizingFlexibleHeight;
        frost.alpha = 0.81;
        [self.view addSubview:frost];
    }

    UILabel *title = PLHomeLabel(self.title, 22, UIFontWeightSemibold, UIFontTextStyleTitle2);
    title.numberOfLines = 0;
    title.accessibilityTraits |= UIAccessibilityTraitHeader;
    UIButton *close = PLHomeButton(nil, @"xmark", NO, YES);
    close.accessibilityLabel = PLClientText(@"Close", @"关闭");
    close.accessibilityIdentifier = @"piulink.matteSheet.close";
    [close.widthAnchor constraintEqualToConstant:44].active = YES;
    [close addTarget:self action:@selector(plCloseSheet) forControlEvents:UIControlEventTouchUpInside];
    UIStackView *header = [[UIStackView alloc] initWithArrangedSubviews:@[title, close]];
    header.alignment = UIStackViewAlignmentCenter;
    header.spacing = 12;

    UIStackView *stack = [[UIStackView alloc] initWithArrangedSubviews:[@[header] arrayByAddingObjectsFromArray:_content]];
    stack.translatesAutoresizingMaskIntoConstraints = NO;
    stack.axis = UILayoutConstraintAxisVertical;
    stack.spacing = 12;
    UIScrollView *scroll = [[UIScrollView alloc] init];
    scroll.translatesAutoresizingMaskIntoConstraints = NO;
    scroll.keyboardDismissMode = UIScrollViewKeyboardDismissModeInteractive;
    scroll.contentInsetAdjustmentBehavior = UIScrollViewContentInsetAdjustmentNever;
    [scroll addSubview:stack];
    UIVisualEffectView *panel = [[UIVisualEffectView alloc] initWithEffect:PLMatteSolid() ? nil :
        [UIBlurEffect effectWithStyle:UIBlurEffectStyleSystemThickMaterial]];
    panel.translatesAutoresizingMaskIntoConstraints = NO;
    panel.layer.cornerCurve = kCACornerCurveContinuous;
    panel.layer.cornerRadius = 24;
    panel.layer.borderWidth = 1;
    panel.layer.borderColor = [PLHomeRim() resolvedColorWithTraitCollection:self.traitCollection].CGColor;
    panel.clipsToBounds = YES;
    panel.contentView.backgroundColor = PLMatteSolid() ? PLClientSurface() :
        PLHomeAlphaColor(0x75FFFFFF, 0x50283C45);
    [panel.contentView addSubview:scroll];
    [self.view addSubview:panel];

    UILayoutGuide *safeArea = self.view.safeAreaLayoutGuide;
    NSLayoutConstraint *fillWidth = [panel.widthAnchor constraintEqualToAnchor:safeArea.widthAnchor constant:-32];
    NSLayoutConstraint *fitHeight = [panel.heightAnchor constraintEqualToAnchor:stack.heightAnchor constant:36];
    NSLayoutConstraint *centerY = [panel.centerYAnchor constraintEqualToAnchor:safeArea.centerYAnchor];
    fillWidth.priority = UILayoutPriorityDefaultHigh;
    fitHeight.priority = UILayoutPriorityDefaultHigh;
    centerY.priority = UILayoutPriorityDefaultLow;
    self.view.keyboardLayoutGuide.followsUndockedKeyboard = NO;
    [NSLayoutConstraint activateConstraints:@[
        fillWidth, fitHeight, centerY,
        [panel.widthAnchor constraintLessThanOrEqualToAnchor:safeArea.widthAnchor constant:-32],
        [panel.widthAnchor constraintLessThanOrEqualToConstant:520],
        [panel.centerXAnchor constraintEqualToAnchor:safeArea.centerXAnchor],
        [panel.topAnchor constraintGreaterThanOrEqualToAnchor:safeArea.topAnchor constant:12],
        [panel.bottomAnchor constraintLessThanOrEqualToAnchor:safeArea.bottomAnchor constant:-12],
        [panel.bottomAnchor constraintLessThanOrEqualToAnchor:self.view.keyboardLayoutGuide.topAnchor constant:-8],
        [scroll.topAnchor constraintEqualToAnchor:panel.contentView.topAnchor],
        [scroll.bottomAnchor constraintEqualToAnchor:panel.contentView.bottomAnchor],
        [scroll.leadingAnchor constraintEqualToAnchor:panel.contentView.leadingAnchor],
        [scroll.trailingAnchor constraintEqualToAnchor:panel.contentView.trailingAnchor],
        [stack.topAnchor constraintEqualToAnchor:scroll.contentLayoutGuide.topAnchor constant:18],
        [stack.bottomAnchor constraintEqualToAnchor:scroll.contentLayoutGuide.bottomAnchor constant:-18],
        [stack.leadingAnchor constraintEqualToAnchor:scroll.contentLayoutGuide.leadingAnchor constant:18],
        [stack.widthAnchor constraintEqualToAnchor:scroll.frameLayoutGuide.widthAnchor constant:-36],
        [scroll.contentLayoutGuide.widthAnchor constraintEqualToAnchor:scroll.frameLayoutGuide.widthAnchor],
    ]];
}
- (void)plCloseSheet {
    [self dismissViewControllerAnimated:!PLMatteReducedMotion() completion:nil];
}
@end

@implementation PLHomeArtwork {
    UIImageView *_mark;
}
- (instancetype)initWithFrame:(CGRect)frame {
    self = [super initWithFrame:frame];
    if (!self) return nil;
    self.userInteractionEnabled = NO;
    self.opaque = NO;
    self.contentMode = UIViewContentModeRedraw;
    _mark = [[UIImageView alloc] initWithImage:[[UIImage imageNamed:@"PLRailMark"]
        imageWithRenderingMode:UIImageRenderingModeAlwaysTemplate]];
    _mark.tintColor = PLClientAccent();
    _mark.contentMode = UIViewContentModeScaleAspectFit;
    [self addSubview:_mark];
    return self;
}
- (CGRect)screenFrame {
    CGFloat width = MIN(CGRectGetWidth(self.bounds) - 24, CGRectGetHeight(self.bounds) * 1.48);
    if (width <= 0) return CGRectZero;
    return CGRectMake((CGRectGetWidth(self.bounds) - width) * 0.5,
                      (CGRectGetHeight(self.bounds) - width * 0.61) * 0.40, width, width * 0.49);
}
- (void)layoutSubviews {
    [super layoutSubviews];
    CGRect screen = [self screenFrame];
    CGFloat size = CGRectGetWidth(screen) * 0.30;
    _mark.frame = CGRectMake(CGRectGetMidX(screen)-size*0.5, CGRectGetMidY(screen)-size*0.5, size, size);
}
- (void)drawRect:(CGRect)rect {
    CGRect screen = [self screenFrame];
    if (CGRectIsEmpty(screen)) return;
    CGFloat width = CGRectGetWidth(screen);
    CGFloat middle = CGRectGetMidX(screen);
    UIBezierPath *stand = [UIBezierPath bezierPathWithRoundedRect:
        CGRectMake(middle-width*0.08, CGRectGetMaxY(screen)-2, width*0.16, width*0.097) cornerRadius:3];
    [PLClientControl() setFill];
    [stand fill];
    UIBezierPath *foot = [UIBezierPath bezierPathWithRoundedRect:
        CGRectMake(middle-width*0.20, CGRectGetMaxY(screen)+width*0.076, width*0.40, width*0.027) cornerRadius:4];
    [PLClientSurface() setFill];
    [foot fill];
    UIBezierPath *glass = [UIBezierPath bezierPathWithRoundedRect:screen cornerRadius:16];
    CGContextRef context = UIGraphicsGetCurrentContext();
    CGContextSaveGState(context);
    CGContextSetShadowWithColor(context, CGSizeMake(0, 7), 14, [UIColor colorWithWhite:0 alpha:0.12].CGColor);
    [PLHomeAlphaColor(0x8CF8FCFB, 0x70435F69) setFill];
    [glass fill];
    CGContextRestoreGState(context);
    [PLHomeRim() setStroke];
    glass.lineWidth = 1.5;
    [glass stroke];
}
- (void)traitCollectionDidChange:(UITraitCollection *)previous {
    [super traitCollectionDidChange:previous];
    if ([self.traitCollection hasDifferentColorAppearanceComparedToTraitCollection:previous]) [self setNeedsDisplay];
}
@end

@implementation PLHomeCoverImageView
- (CGSize)intrinsicContentSize {
    return CGSizeMake(UIViewNoIntrinsicMetric, UIViewNoIntrinsicMetric);
}
@end

@implementation PLHomeCard
- (void)configureSurface {
    self.layer.cornerRadius = 24;
    self.layer.cornerCurve = kCACornerCurveContinuous;
    self.layer.borderWidth = 1;
    self.clipsToBounds = YES;
    [self updateHomeSurface];
}

- (void)updateHomeSurface {
    CAGradientLayer *gradient = (CAGradientLayer *)self.layer;
    if (self.plain) {
        gradient.colors = nil;
        gradient.borderWidth = self.emphasized ? 1.5 : 0;
        gradient.borderColor = [PLClientAccent() resolvedColorWithTraitCollection:self.traitCollection].CGColor;
        return;
    }
    UIColor *start = PLAndroidColor(0xFFFFFF, self.available ? 0x2C414A : 0x26373F);
    UIColor *middle = PLAndroidColor(0xEDF5F1, self.available ? 0x23353E : 0x202F37);
    UIColor *end = PLAndroidColor(0xDFEAE8, 0x1B2A30);
    UIColor *rim = self.emphasized ? PLClientAccent() : (self.available ? PLHomeRim() : PLHomeSubtleRim());
    UITraitCollection *traits = self.traitCollection;
    gradient.startPoint = CGPointMake(0, 0);
    gradient.endPoint = CGPointMake(0.85, 1);
    gradient.locations = @[@0, @0.38, @1];
    gradient.colors = @[
        (__bridge id)[start resolvedColorWithTraitCollection:traits].CGColor,
        (__bridge id)[middle resolvedColorWithTraitCollection:traits].CGColor,
        (__bridge id)[end resolvedColorWithTraitCollection:traits].CGColor,
    ];
    gradient.borderColor = [rim resolvedColorWithTraitCollection:traits].CGColor;
    gradient.borderWidth = self.emphasized ? 1.5 : 1;
}
+ (Class)layerClass { return CAGradientLayer.class; }
- (void)setEmphasized:(BOOL)emphasized {
    _emphasized = emphasized;
    [self updateHomeSurface];
}
- (void)traitCollectionDidChange:(UITraitCollection *)previous {
    [super traitCollectionDidChange:previous];
    if ([self.traitCollection hasDifferentColorAppearanceComparedToTraitCollection:previous]) [self updateHomeSurface];
}
@end

@implementation PLHomeTab {
    UIStackView *_content;
    UIImageView *_icon;
    UIView *_selection;
    UILabel *_label;
}
- (instancetype)initWithTitle:(NSString *)title symbol:(NSString *)symbol {
    self = [super initWithFrame:CGRectZero];
    if (!self) return nil;
    self.isAccessibilityElement = YES;
    self.accessibilityLabel = title;

    _icon = [[UIImageView alloc] initWithImage:[UIImage systemImageNamed:symbol withConfiguration:
        [UIImageSymbolConfiguration configurationWithPointSize:22 weight:UIImageSymbolWeightRegular]]];
    _icon.translatesAutoresizingMaskIntoConstraints = NO;
    _selection = [UIView new];
    _selection.layer.cornerRadius = 15;
    _selection.layer.cornerCurve = kCACornerCurveContinuous;
    [_selection addSubview:_icon];

    _label = PLHomeLabel(title, 12, UIFontWeightRegular, UIFontTextStyleCaption1);
    _label.textAlignment = NSTextAlignmentCenter;
    _label.numberOfLines = 0;
    [_label setContentCompressionResistancePriority:UILayoutPriorityDefaultLow forAxis:UILayoutConstraintAxisHorizontal];

    _content = [[UIStackView alloc] initWithArrangedSubviews:@[_selection, _label]];
    _content.alignment = UIStackViewAlignmentCenter;
    _content.spacing = 3;
    _content.userInteractionEnabled = NO;
    _content.translatesAutoresizingMaskIntoConstraints = NO;
    [self addSubview:_content];
    [NSLayoutConstraint activateConstraints:@[
        [_content.centerXAnchor constraintEqualToAnchor:self.centerXAnchor],
        [_content.centerYAnchor constraintEqualToAnchor:self.centerYAnchor],
        [_content.leadingAnchor constraintGreaterThanOrEqualToAnchor:self.leadingAnchor constant:4],
        [_content.trailingAnchor constraintLessThanOrEqualToAnchor:self.trailingAnchor constant:-4],
        [_selection.widthAnchor constraintEqualToConstant:56],
        [_selection.heightAnchor constraintEqualToConstant:32],
        [_icon.centerXAnchor constraintEqualToAnchor:_selection.centerXAnchor],
        [_icon.centerYAnchor constraintEqualToAnchor:_selection.centerYAnchor],
    ]];
    [self setSelected:NO];
    [self useAccessibilityLayout:NO];
    return self;
}
- (void)setSelected:(BOOL)selected {
    [super setSelected:selected];
    self.accessibilityTraits = UIAccessibilityTraitButton | (selected ? UIAccessibilityTraitSelected : 0);
    _label.textColor = selected ? PLClientInk() : PLHomeQuietInk();
    _icon.tintColor = selected ? PLHomePearlInk() : PLHomeQuietInk();
    _selection.backgroundColor = selected ? PLHomePearl() : UIColor.clearColor;
}
- (void)useAccessibilityLayout:(BOOL)accessibility {
    _content.axis = accessibility ? UILayoutConstraintAxisHorizontal : UILayoutConstraintAxisVertical;
    _content.spacing = accessibility ? 6 : 3;
    UIFont *base = [UIFont systemFontOfSize:accessibility ? 17 : 12 weight:UIFontWeightMedium];
    UIFontMetrics *metrics = [UIFontMetrics metricsForTextStyle:accessibility ? UIFontTextStyleBody : UIFontTextStyleCaption1];
    _label.font = [metrics scaledFontForFont:base maximumPointSize:accessibility ? 26 : 17];
}
- (void)setHighlighted:(BOOL)highlighted {
    [super setHighlighted:highlighted];
    if (PLMatteReducedMotion()) return;
    [UIView animateWithDuration:0.21 delay:0 usingSpringWithDamping:0.83 initialSpringVelocity:0.3
                        options:UIViewAnimationOptionBeginFromCurrentState | UIViewAnimationOptionAllowUserInteraction animations:^{
        self->_content.transform = highlighted ? CGAffineTransformMakeScale(0.96, 0.96) : CGAffineTransformIdentity;
    } completion:nil];
}
@end
#endif
