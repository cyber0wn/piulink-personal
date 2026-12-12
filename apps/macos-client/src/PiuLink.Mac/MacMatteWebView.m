#import <Cocoa/Cocoa.h>
#import <WebKit/WebKit.h>

typedef void (*MatteMessage)(const char *json);
typedef void (*MatteLifecycle)(int32_t event);
typedef NS_ENUM(int32_t, PLMatteEvent) { PLMatteLoaded = 1, PLMattePresented = 2, PLMatteFailed = 3 };

@interface PLMatteController : NSObject <WKScriptMessageHandler, WKNavigationDelegate>
@property(nonatomic) MatteMessage receive;
@property(nonatomic) MatteLifecycle lifecycle;
@property(nonatomic, copy) NSString *markup;
@property(nonatomic, strong) WKNavigation *navigation;
@property(nonatomic) BOOL allowsInitialBlank;
@property(nonatomic) BOOL committed;
@property(nonatomic) BOOL presented;
- (BOOL)loadInto:(WKWebView *)webView;
- (void)fail:(WKWebView *)webView;
@end

@implementation PLMatteController
- (BOOL)loadInto:(WKWebView *)webView {
    self.navigation = nil;
    self.committed = self.presented = NO;
    webView.hidden = YES;
    [webView stopLoading];
    self.allowsInitialBlank = YES;
    self.navigation = [webView loadHTMLString:self.markup baseURL:nil];
    return self.navigation != nil;
}
- (void)fail:(WKWebView *)webView {
    if (!self.navigation) return;
    self.navigation = nil;
    self.allowsInitialBlank = self.committed = self.presented = NO;
    webView.hidden = YES;
    if (self.lifecycle) self.lifecycle(PLMatteFailed);
}
- (void)userContentController:(WKUserContentController *)controller didReceiveScriptMessage:(WKScriptMessage *)message {
    if (!self.presented || !self.receive || !message.frameInfo.mainFrame || ![message.body isKindOfClass:NSString.class]) return;
    NSString *json = message.body;
    if (json.length <= 16384) self.receive(json.UTF8String);
}
- (void)webView:(WKWebView *)webView decidePolicyForNavigationAction:(WKNavigationAction *)action
decisionHandler:(void (^)(WKNavigationActionPolicy))decide {
    BOOL initial = self.allowsInitialBlank && action.targetFrame.mainFrame &&
        [action.request.URL.absoluteString isEqualToString:@"about:blank"];
    if (initial) self.allowsInitialBlank = NO;
    decide(initial ? WKNavigationActionPolicyAllow : WKNavigationActionPolicyCancel);
}
- (void)webView:(WKWebView *)webView didFinishNavigation:(WKNavigation *)navigation {
    if (!navigation || navigation != self.navigation) return;
    self.committed = YES;
    if (self.lifecycle) self.lifecycle(PLMatteLoaded);
}
- (void)webView:(WKWebView *)webView didFailProvisionalNavigation:(WKNavigation *)navigation withError:(NSError *)error {
    if (navigation == self.navigation) [self fail:webView];
}
- (void)webView:(WKWebView *)webView didFailNavigation:(WKNavigation *)navigation withError:(NSError *)error {
    if (navigation == self.navigation) [self fail:webView];
}
- (void)webViewWebContentProcessDidTerminate:(WKWebView *)webView {
    [self fail:webView];
}
@end

@interface PLMatteWebView : WKWebView
@property(nonatomic, strong) PLMatteController *bridge;
@end
@implementation PLMatteWebView
@end

void *PiuLinkMatteCreateWithLifecycle(const char *markup, MatteMessage callback, MatteLifecycle lifecycle) {
    if (!markup || !callback || !lifecycle) return NULL;
    NSString *html = [NSString stringWithUTF8String:markup];
    if (!html) return NULL;
    PLMatteController *controller = [PLMatteController new];
    controller.receive = callback;
    controller.lifecycle = lifecycle;
    controller.markup = html;
    WKWebViewConfiguration *configuration = [WKWebViewConfiguration new];
    configuration.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
    [configuration.userContentController addScriptMessageHandler:controller name:@"piulink"];
    PLMatteWebView *view = [[PLMatteWebView alloc] initWithFrame:NSZeroRect configuration:configuration];
    view.bridge = controller;
    view.navigationDelegate = controller;
    if (![controller loadInto:view]) {
        [configuration.userContentController removeScriptMessageHandlerForName:@"piulink"];
        return NULL;
    }
    return (__bridge_retained void *)view;
}

int32_t PiuLinkMatteReload(void *handle) {
    if (!handle) return 0;
    PLMatteWebView *view = (__bridge PLMatteWebView *)handle;
    return [view.bridge loadInto:view] ? 1 : 0;
}

void PiuLinkMatteSetState(void *handle, const char *state) {
    if (!handle || !state) return;
    PLMatteWebView *view = (__bridge PLMatteWebView *)handle;
    if (!view.bridge.committed) return;
    NSString *json = [NSString stringWithUTF8String:state];
    WKNavigation *navigation = view.bridge.navigation;
    [view evaluateJavaScript:[NSString stringWithFormat:@"window.PiuLinkRender(%@)", json] completionHandler:^(id result, NSError *error) {
        PLMatteController *bridge = view.bridge;
        if (!bridge.lifecycle || navigation != bridge.navigation) return;
        if (error) { [bridge fail:view]; return; }
        if (!bridge.presented) {
            bridge.presented = YES;
            view.hidden = NO;
            bridge.lifecycle(PLMattePresented);
        }
    }];
}

void PiuLinkMatteDestroy(void *handle) {
    if (!handle) return;
    PLMatteWebView *view = (__bridge_transfer PLMatteWebView *)handle;
    view.bridge.receive = NULL;
    view.bridge.lifecycle = NULL;
    view.navigationDelegate = nil;
    [view.configuration.userContentController removeScriptMessageHandlerForName:@"piulink"];
    [view stopLoading];
    [view removeFromSuperview];
}

void PiuLinkMatteCapture(void *handle, const char *destination) {
    if (!handle || !destination) return;
    PLMatteWebView *view = (__bridge PLMatteWebView *)handle;
    NSString *path = [NSString stringWithUTF8String:destination];
    NSString *measure = @"JSON.stringify(Object.fromEntries(['#p-titlebar','.p-homebar','#p-home-content','.p-hero-card','.p-hero-text','.p-device-art','.p-device-group','.p-device-row','.p-footer-bar','#p-overlay','#p-modal','.p-modal-head','.p-modal-body','.p-tabs'].map(key=>{const item=document.querySelector(key);if(!item)return[key,null];const r=item.getBoundingClientRect(),s=getComputedStyle(item);return[key,{x:r.x,y:r.y,width:r.width,height:r.height,font:s.fontFamily,background:s.backgroundColor,blur:s.backdropFilter}]})))";
    [view evaluateJavaScript:measure completionHandler:^(id result, NSError *error) {
        if (error || ![result isKindOfClass:NSString.class]) return;
        NSString *metadata = [[path stringByDeletingPathExtension] stringByAppendingPathExtension:@"json"];
        [result writeToFile:metadata atomically:YES encoding:NSUTF8StringEncoding error:NULL];
    }];
    [view takeSnapshotWithConfiguration:nil completionHandler:^(NSImage *image, NSError *error) {
        NSData *tiff = image.TIFFRepresentation;
        if (!tiff || error) return;
        NSBitmapImageRep *bitmap = [[NSBitmapImageRep alloc] initWithData:tiff];
        NSData *png = [bitmap representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
        [png writeToFile:path atomically:YES];
    }];
}

void PiuLinkMatteInvoke(void *handle, const char *action) {
    if (!handle || !action) return;
    PLMatteWebView *view = (__bridge PLMatteWebView *)handle;
    NSString *name = [NSString stringWithUTF8String:action];
    NSCharacterSet *invalid = [[NSCharacterSet characterSetWithCharactersInString:@"abcdefghijklmnopqrstuvwxyz-"] invertedSet];
    if (!name.length || [name rangeOfCharacterFromSet:invalid].location != NSNotFound) return;
    NSString *selector = [name isEqualToString:@"settings-tab-community"]
        ? @"[data-action=settings-tab][data-tab=community]"
        : [NSString stringWithFormat:@"[data-action=%@]", name];
    NSString *program = [NSString stringWithFormat:@"document.querySelector('%@')?.click()", selector];
    [view evaluateJavaScript:program completionHandler:nil];
}
