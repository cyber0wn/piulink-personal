#import <UIKit/UIKit.h>

void PLShowKeyMappings(UIViewController *presenter);
void PLLoadHardwareKeyMappings(void);
void PLSendMappedKey(short key, char action, char modifiers);
