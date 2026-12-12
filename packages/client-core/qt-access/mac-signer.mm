#import "PLAppleDeviceKey.h"
#include <QByteArray>
#include <QString>

bool signDeviceTranscript(const QString&, const QByteArray& text, QByteArray& spki, QByteArray& signature) {
    @autoreleasepool {
        PLAppleDeviceKey *key = [PLAppleDeviceKey new];
#if !__has_feature(objc_arc)
        [key autorelease];
#endif
        NSData *pub = [key publicKey:nullptr];
        NSData *sig = pub ? [key sign:[NSData dataWithBytes:text.constData() length:text.size()] error:nullptr] : nil;
        if (!sig) return false;
        spki = QByteArray(static_cast<const char*>(pub.bytes), pub.length);
        signature = QByteArray(static_cast<const char*>(sig.bytes), sig.length);
        return true;
    }
}
