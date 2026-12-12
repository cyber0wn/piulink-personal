#import <UIKit/UIKit.h>
#import "PLMobileBridge.h"
@class TemporaryHost;
typedef void (^PLDeviceAccessAnswer)(NSString *password, BOOL requestApproval, BOOL cancelled);
typedef void (^PLDeviceAccessChallenge)(NSString *detail, PLDeviceAccessAnswer answer);

@interface PLDeviceAccess : NSObject
+ (BOOL)isPresentationLink:(NSString *)text;
+ (BOOL)requiredForHost:(TemporaryHost *)host;
+ (BOOL)hasConfirmedProtectedIdentityForHost:(TemporaryHost *)host;
+ (void)authorizeHost:(TemporaryHost *)host from:(UIViewController *)presenter
           completion:(void (^)(MobileAccessGrant *grant))completion;
+ (void)authorizeHost:(TemporaryHost *)host from:(UIViewController *)presenter
            challenge:(PLDeviceAccessChallenge)challenge attempt:(NSProgress *)attempt
           completion:(void (^)(MobileAccessGrant *grant))completion;
@end
