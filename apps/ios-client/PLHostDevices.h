#import <UIKit/UIKit.h>
@class ServerInfoResponse;

NSArray<NSString *> *PLAvailableGamepads(ServerInfoResponse *info);
NSString *PLRequestedGamepad(NSData *hostCertificate, NSArray<NSString *> *available);
void PLChooseGamepad(UIViewController *presenter, UIView *source, NSData *hostCertificate, NSArray<NSString *> *available);

@interface PLSessionMicrophone : NSObject
- (instancetype)initWithAddress:(NSString *)address port:(uint16_t)port certificate:(NSData *)certificate lease:(NSString *)lease;
@property (nonatomic, readonly) BOOL busy;
@property (nonatomic, readonly) NSString *detail;
- (void)chooseFrom:(UIViewController *)presenter source:(UIView *)source refresh:(void (^)(void))refresh;
- (void)stop;
@end
