#import <UIKit/UIKit.h>

static inline UIColor *PLAndroidColor(uint32_t light, uint32_t dark) {
    return [UIColor colorWithDynamicProvider:^UIColor *(UITraitCollection *traits) {
        uint32_t rgb = traits.userInterfaceStyle == UIUserInterfaceStyleDark ? dark : light;
        return [UIColor colorWithRed:((rgb >> 16) & 255) / 255.0
                               green:((rgb >> 8) & 255) / 255.0
                                blue:(rgb & 255) / 255.0 alpha:1];
    }];
}

static inline NSString *PLClientText(NSString *english, NSString *chinese) {
    return [NSLocale.preferredLanguages.firstObject hasPrefix:@"zh"] ? chinese : english;
}

static inline UIColor *PLClientCanvas(void) { return PLAndroidColor(0xDDE7E5, 0x152128); }
static inline UIColor *PLClientSurface(void) { return PLAndroidColor(0xF3F7F4, 0x213139); }
static inline UIColor *PLClientRail(void) { return PLAndroidColor(0xDFEAE8, 0x19282F); }
static inline UIColor *PLClientControl(void) { return PLAndroidColor(0xE1EBE9, 0x2C3F47); }
static inline UIColor *PLClientInk(void) { return PLAndroidColor(0x24323A, 0xEFF5F4); }
static inline UIColor *PLClientMuted(void) { return PLAndroidColor(0x52646C, 0xAABFC3); }
static inline UIColor *PLClientAccent(void) { return PLAndroidColor(0x3D5964, 0xBDDBDE); }
static inline UIColor *PLClientOnAccent(void) { return PLAndroidColor(0xFFFFFF, 0x17282F); }
static inline UIColor *PLClientOnline(void) { return PLAndroidColor(0x2E6B52, 0x85CDA9); }

static NSString * const PLMatteSolidPreference = @"PiuLink.MatteSolid";
static NSString * const PLMatteReducedMotionPreference = @"PiuLink.MatteReducedMotion";

static inline BOOL PLMatteSolid(void) {
    return UIAccessibilityIsReduceTransparencyEnabled() ||
        [NSUserDefaults.standardUserDefaults boolForKey:PLMatteSolidPreference];
}

static inline BOOL PLMatteReducedMotion(void) {
    return UIAccessibilityIsReduceMotionEnabled() ||
        [NSUserDefaults.standardUserDefaults boolForKey:PLMatteReducedMotionPreference];
}

static inline void PLBentoSurface(UIView *view, UIColor *fill) {
    view.backgroundColor = fill;
    view.layer.cornerRadius = 18;
    view.layer.cornerCurve = kCACornerCurveContinuous;
    view.layer.borderWidth = 1;
    view.layer.borderColor = [UIColor colorWithWhite:0.5 alpha:0.24].CGColor;
    view.clipsToBounds = YES;
}

static inline void PLAnimateBentoEntrance(UIView *view, NSTimeInterval duration, CGFloat offset) {
    if (PLMatteReducedMotion() || !view.window) return;
    view.transform = CGAffineTransformMakeTranslation(0, offset);
    view.alpha = 0.8;
    [UIView animateWithDuration:duration delay:0 usingSpringWithDamping:0.9
         initialSpringVelocity:0.35 options:UIViewAnimationOptionBeginFromCurrentState | UIViewAnimationOptionAllowUserInteraction
         animations:^{
        view.alpha = 1;
        view.transform = CGAffineTransformIdentity;
    } completion:nil];
}

static inline UIButton *PLClientButton(NSString *title, NSString *symbol, BOOL primary) {
    UIButtonConfiguration *configuration = UIButtonConfiguration.filledButtonConfiguration;
    configuration.title = title;
    configuration.image = [UIImage systemImageNamed:symbol];
    configuration.imagePadding = 8;
    configuration.baseBackgroundColor = primary ? PLClientAccent() : PLClientControl();
    configuration.baseForegroundColor = primary ? PLClientOnAccent() : PLClientInk();
    configuration.cornerStyle = UIButtonConfigurationCornerStyleMedium;
    configuration.contentInsets = NSDirectionalEdgeInsetsMake(10, 14, 10, 14);
    UIButton *button = [UIButton buttonWithConfiguration:configuration primaryAction:nil];
    [button.heightAnchor constraintGreaterThanOrEqualToConstant:44].active = YES;
    return button;
}
