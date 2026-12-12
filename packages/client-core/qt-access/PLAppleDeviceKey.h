#import <Foundation/Foundation.h>

@interface PLAppleDeviceKey : NSObject
- (NSData *)publicKey:(NSError **)error;
- (NSData *)sign:(NSData *)message error:(NSError **)error;
@end
