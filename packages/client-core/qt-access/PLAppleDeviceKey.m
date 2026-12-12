#import "PLAppleDeviceKey.h"
#import <Security/Security.h>
#import <TargetConditionals.h>
#if TARGET_OS_OSX
#import <sys/stat.h>
#import <errno.h>
#import <fcntl.h>
#import <unistd.h>
#endif

@implementation PLAppleDeviceKey {
    SecKeyRef _key;
}
- (void)dealloc {
    if (_key) CFRelease(_key);
#if !__has_feature(objc_arc)
    [super dealloc];
#endif
}

- (BOOL)open:(NSError **)error {
    if (_key) return YES;
#if TARGET_OS_OSX
    NSArray<NSURL *> *urls = [[NSFileManager defaultManager] URLsForDirectory:NSApplicationSupportDirectory inDomains:NSUserDomainMask];
    NSURL *base = urls.firstObject ?: [NSURL fileURLWithPath:[NSHomeDirectory() stringByAppendingPathComponent:@"Library/Application Support"] isDirectory:YES];
    NSURL *dir = [base URLByAppendingPathComponent:@"PiuLink" isDirectory:YES];
    NSURL *fileURL = [dir URLByAppendingPathComponent:@"device-access-x963.bin" isDirectory:NO];
    NSDictionary *baseAttrs = @{
        (__bridge id)kSecAttrKeyType: (__bridge id)kSecAttrKeyTypeECSECPrimeRandom,
        (__bridge id)kSecAttrKeyClass: (__bridge id)kSecAttrKeyClassPrivate,
        (__bridge id)kSecAttrKeySizeInBits: @256
    };
    NSError *failure = nil;
    NSData *existing = [NSData dataWithContentsOfURL:fileURL options:0 error:&failure];
    if (!existing && [failure.domain isEqualToString:NSCocoaErrorDomain] && failure.code == NSFileReadNoSuchFileError) {
        NSDictionary *genAttrs = @{
            (__bridge id)kSecAttrKeyType: (__bridge id)kSecAttrKeyTypeECSECPrimeRandom,
            (__bridge id)kSecAttrKeySizeInBits: @256,
            (__bridge id)kSecAttrIsPermanent: @NO
        };
        CFErrorRef generationError = NULL;
        SecKeyRef generated = SecKeyCreateRandomKey((__bridge CFDictionaryRef)genAttrs, &generationError);
        NSData *raw = generated ? CFBridgingRelease(SecKeyCopyExternalRepresentation(generated, &generationError)) : nil;
        if (generated) CFRelease(generated);
        failure = CFBridgingRelease(generationError);
        if (raw.length && [[NSFileManager defaultManager] createDirectoryAtURL:dir withIntermediateDirectories:YES
                attributes:@{NSFilePosixPermissions: @0700} error:&failure]) {
            // Publish a complete private file without replacing a key created by another process.
            NSURL *temp = [dir URLByAppendingPathComponent:NSUUID.UUID.UUIDString];
            int fd = open(temp.fileSystemRepresentation, O_CREAT | O_EXCL | O_WRONLY, 0600);
            int savedError = fd < 0 ? errno : 0;
            if (fd >= 0) {
                const uint8_t *bytes = raw.bytes;
                for (NSUInteger offset = 0; offset < raw.length;) {
                    ssize_t n = write(fd, bytes + offset, raw.length - offset);
                    if (n < 0 && errno == EINTR) continue;
                    if (n <= 0) { savedError = n ? errno : EIO; break; }
                    offset += (NSUInteger)n;
                }
                if (!savedError && fsync(fd) < 0) savedError = errno;
                if (close(fd) < 0 && !savedError) savedError = errno;
                if (!savedError && link(temp.fileSystemRepresentation, fileURL.fileSystemRepresentation) < 0 && errno != EEXIST)
                    savedError = errno;
                unlink(temp.fileSystemRepresentation);
            }
            if (savedError) failure = [NSError errorWithDomain:NSPOSIXErrorDomain code:savedError userInfo:nil];
            else existing = [NSData dataWithContentsOfURL:fileURL options:0 error:&failure];
        }
    }
    if (existing) {
        CFErrorRef decodeError = NULL;
        _key = SecKeyCreateWithData((__bridge CFDataRef)existing, (__bridge CFDictionaryRef)baseAttrs, &decodeError);
        failure = CFBridgingRelease(decodeError);
        if (_key) return YES;
    }
    if (error) *error = failure ?: [NSError errorWithDomain:NSOSStatusErrorDomain code:errSecNotAvailable userInfo:nil];
    return NO;
#else
    NSData *tag = [@"labs.atipiu.piulink.access.v1" dataUsingEncoding:NSUTF8StringEncoding];
    NSDictionary *query = @{
        (__bridge id)kSecClass: (__bridge id)kSecClassKey,
        (__bridge id)kSecAttrApplicationTag: tag,
        (__bridge id)kSecAttrKeyType: (__bridge id)kSecAttrKeyTypeECSECPrimeRandom,
        (__bridge id)kSecAttrKeyClass: (__bridge id)kSecAttrKeyClassPrivate,
        (__bridge id)kSecAttrTokenID: (__bridge id)kSecAttrTokenIDSecureEnclave,
        (__bridge id)kSecReturnRef: @YES
    };
    OSStatus status = SecItemCopyMatching((__bridge CFDictionaryRef)query, (CFTypeRef *)&_key);
    if (status == errSecSuccess) return YES;
    if (status != errSecItemNotFound) {
        if (error) *error = [NSError errorWithDomain:NSOSStatusErrorDomain code:status userInfo:nil];
        return NO;
    }
    CFErrorRef failure = NULL;
    SecAccessControlRef policy = SecAccessControlCreateWithFlags(NULL,
        kSecAttrAccessibleWhenUnlockedThisDeviceOnly, kSecAccessControlPrivateKeyUsage, &failure);
    if (policy) {
        NSDictionary *attrs = @{
            (__bridge id)kSecAttrKeyType: (__bridge id)kSecAttrKeyTypeECSECPrimeRandom,
            (__bridge id)kSecAttrKeySizeInBits: @256,
            (__bridge id)kSecAttrTokenID: (__bridge id)kSecAttrTokenIDSecureEnclave,
            (__bridge id)kSecPrivateKeyAttrs: @{
                (__bridge id)kSecAttrApplicationTag: tag,
                (__bridge id)kSecAttrIsPermanent: @YES,
                (__bridge id)kSecAttrAccessControl: (__bridge id)policy
            }
        };
        _key = SecKeyCreateRandomKey((__bridge CFDictionaryRef)attrs, &failure);
        CFRelease(policy);
    }
    NSError *cause = CFBridgingRelease(failure);
    if (!_key && error) *error = cause ?: [NSError errorWithDomain:NSOSStatusErrorDomain code:errSecNotAvailable userInfo:nil];
    return _key != NULL;
#endif
}
- (NSData *)publicKey:(NSError **)error {
    if (![self open:error]) return nil;
    SecKeyRef pub = SecKeyCopyPublicKey(_key);
    CFErrorRef failure = NULL;
    NSData *point = pub ? CFBridgingRelease(SecKeyCopyExternalRepresentation(pub, &failure)) : nil;
    if (pub) CFRelease(pub);
    NSError *cause = CFBridgingRelease(failure);
    if (point.length != 65 || ((const uint8_t *)point.bytes)[0] != 4) {
        if (error) *error = cause ?: [NSError errorWithDomain:NSOSStatusErrorDomain code:errSecDecode userInfo:nil];
        return nil;
    }
    // RFC 5480 SubjectPublicKeyInfo for an uncompressed prime256v1 point.
    const uint8_t prefix[] = {0x30,0x59,0x30,0x13,0x06,0x07,0x2a,0x86,0x48,0xce,0x3d,0x02,0x01,
        0x06,0x08,0x2a,0x86,0x48,0xce,0x3d,0x03,0x01,0x07,0x03,0x42,0x00};
    NSMutableData *spki = [NSMutableData dataWithBytes:prefix length:sizeof(prefix)];
    [spki appendData:point];
    return spki;
}
- (NSData *)sign:(NSData *)message error:(NSError **)error {
    if (![self open:error]) return nil;
    CFErrorRef failure = NULL;
    NSData *signature = CFBridgingRelease(SecKeyCreateSignature(_key, kSecKeyAlgorithmECDSASignatureMessageX962SHA256,
        (__bridge CFDataRef)message, &failure));
    NSError *cause = CFBridgingRelease(failure);
    if (!signature && error) *error = cause;
    return signature;
}
@end

