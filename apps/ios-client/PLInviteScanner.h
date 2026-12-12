#import <UIKit/UIKit.h>

NS_ASSUME_NONNULL_BEGIN

@interface PLInviteScanner : UIViewController
- (instancetype)initWithResult:(void (^)(NSString * _Nullable invitation, BOOL paste))result;
@end

NS_ASSUME_NONNULL_END
