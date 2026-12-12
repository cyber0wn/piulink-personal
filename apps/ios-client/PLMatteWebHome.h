#ifndef PL_MATTE_WEB_HOME_H
#define PL_MATTE_WEB_HOME_H

#import <WebKit/WebKit.h>
#include <stdio.h>

@class PLMatteWebHome;
@interface PLMatteWebMessageSink : NSObject <WKScriptMessageHandler>
@property (nonatomic, weak) PLMatteWebHome *home;
@end

@interface PLMatteWebHome : WKWebView <WKNavigationDelegate>
@property (nonatomic, copy) void (^command)(NSString *, NSArray *);
@property (nonatomic, copy) void (^ready)(void);
@property (nonatomic, copy) void (^fallback)(void);
- (instancetype)initWithPage:(NSURL *)page settings:(NSDictionary *)settings;
- (void)updateSafeArea:(UIEdgeInsets)insets;
- (void)updateSettings:(NSDictionary *)settings;
- (void)updateComputers:(NSArray<NSDictionary *> *)computers;
- (void)selectComputer:(NSString *)identifier;
- (void)updateApps:(NSDictionary *)apps;
- (void)updatePairing:(NSDictionary *)pairing;
- (void)updateConnecting:(BOOL)connecting message:(NSString *)message hostID:(NSString *)hostID;
- (void)toast:(NSString *)message;
- (void)showAddressError:(NSString *)message;
- (void)closeNewConnection;
- (void)openNewConnection;
- (void)receive:(WKScriptMessage *)message;
- (BOOL)usesPage;
- (BOOL)hasPage;
@end

static inline NSString *PLWebJSONString(id value) {
    NSData *bytes = [NSJSONSerialization dataWithJSONObject:value options:NSJSONWritingFragmentsAllowed error:nil];
    return [[NSString alloc] initWithData:bytes encoding:NSUTF8StringEncoding] ?: @"null";
}

static NSDictionary<NSString *, NSNumber *> *PLMatteWebCommands(void) {
    return @{
        @"addManual": @1, @"cancelConnect": @0, @"cancelPairing": @0, @"connectDesktop": @2,
        @"launchApp": @4, @"loadApps": @2, @"openAssistant": @1,
        @"openDeviceRoutes": @1, @"openExternalUrl": @1, @"openFullSettings": @0,
        @"openHistory": @0, @"openLogs": @0, @"openSetupWizard": @0, @"openSsh": @1,
        @"openTailscale": @0, @"openUpdates": @0, @"quitRunningApp": @1, @"refreshDiscovery": @0,
        @"removeComputer": @1, @"requestOwnerApproval": @0, @"scanQr": @0, @"sendFile": @1,
        @"selectHost": @1, @"setPref": @2, @"setRemark": @2, @"submitAccessPassword": @1, @"wakeComputer": @1,
    };
}

@implementation PLMatteWebHome {
    NSURL *_page;
    WKNavigation *_navigation;
    NSString *_bridgeInstance;
    BOOL _loaded;
    BOOL _retried;
    NSString *_selectedComputer;
    NSArray<NSDictionary *> *_computers;
    NSDictionary *_settings;
    UIEdgeInsets _insets;
}
- (instancetype)initWithPage:(NSURL *)page settings:(NSDictionary *)settings {
    WKWebViewConfiguration *configuration = [WKWebViewConfiguration new];
    configuration.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
    configuration.preferences.javaScriptCanOpenWindowsAutomatically = NO;
    WKUserContentController *content = configuration.userContentController;
    PLMatteWebMessageSink *sink = [PLMatteWebMessageSink new];
    [content addScriptMessageHandler:sink name:@"piulink"];
    NSString *initial = PLWebJSONString(settings);
    NSString *methods = PLWebJSONString(PLMatteWebCommands().allKeys);
    NSString *script = [NSString stringWithFormat:
        @"(()=>{const bridge=Object.create(null);let prefs=%@;"
         "const instance=Array.from(crypto.getRandomValues(new Uint8Array(16)),byte=>byte.toString(16).padStart(2,'0')).join('');"
         "Object.defineProperty(window,'plBridgeInstance',{value:instance});"
         "for(const method of %@) bridge[method]=(...args)=>window.webkit.messageHandlers.piulink.postMessage({instance,method,args});"
         "bridge.getSettingsJson=()=>JSON.stringify(prefs);"
         "Object.defineProperty(window,'PiuLinkNative',{value:Object.freeze(bridge)});"
         "window.plSetSettings=value=>{prefs=value;if(typeof loadSettingsFromNative==='function')loadSettingsFromNative();if(typeof renderModal==='function' && typeof state!=='undefined' && ['settings','quality','input','audio','about'].includes(state.modal))renderModal();};"
         "})();", initial, methods];
    [content addUserScript:[[WKUserScript alloc] initWithSource:script injectionTime:WKUserScriptInjectionTimeAtDocumentStart forMainFrameOnly:YES]];
    self = [super initWithFrame:CGRectZero configuration:configuration];
    if (self) {
        sink.home = self;
        _page = page;
        _settings = [settings copy];
        self.navigationDelegate = self;
        self.opaque = NO;
        self.backgroundColor = [UIColor colorWithRed:0.72 green:0.78 blue:0.79 alpha:1];
        self.scrollView.backgroundColor = self.backgroundColor;
        self.scrollView.contentInsetAdjustmentBehavior = UIScrollViewContentInsetAdjustmentNever;
        self.scrollView.bounces = NO;
        self.accessibilityIdentifier = @"piulink.matte.webHome";
        _navigation = [self loadFileURL:_page allowingReadAccessToURL:_page];
    }
    return self;
}

- (void)webView:(WKWebView *)webView decidePolicyForNavigationAction:(WKNavigationAction *)navigationAction
decisionHandler:(void (^)(WKNavigationActionPolicy))decisionHandler {
    BOOL localPage = navigationAction.targetFrame.mainFrame &&
        [_page.absoluteURL isEqual:navigationAction.request.URL.absoluteURL];
    decisionHandler(localPage ? WKNavigationActionPolicyAllow : WKNavigationActionPolicyCancel);
}

- (void)webView:(WKWebView *)webView didFinishNavigation:(WKNavigation *)navigation {
    if (navigation != _navigation) return;
    __weak typeof(self) weakSelf = self;
    [self evaluateJavaScript:@"document.querySelector('#piulink-app #p-home-scroll') && "
                             "window.PiuLinkNative && typeof window.onComputersUpdated === 'function' "
                             "? window.plBridgeInstance : null"
           completionHandler:^(id result, NSError *error) {
        PLMatteWebHome *owner = weakSelf;
        if (!owner || owner->_navigation != navigation) return;
        if (error || ![result isKindOfClass:NSString.class] || [result length] != 32) {
            [owner activateFallback:@"validation"];
            return;
        }
        owner->_bridgeInstance = [result copy];
        owner->_loaded = YES;
        NSLog(@"PiuLink Matte startup: bundled WKWebView DOM and bridge ready");
        fputs("PiuLink Matte startup: bundled WKWebView DOM and bridge ready\n", stderr);
        [owner callPage:@"window.onComputersUpdated(value);" arguments:@{@"value": PLWebJSONString(owner->_computers ?: @[])}];
        [owner updateSettings:owner->_settings ?: @{}];
        [owner applySelectedComputer];
        [owner applyInsets];
        if (owner.ready) owner.ready();
    }];
}

- (void)activateFallback:(NSString *)stage {
    _loaded = NO;
    _bridgeInstance = nil;
    _navigation = nil;
    NSLog(@"PiuLink Matte startup: native fallback (%@)", stage);
    fprintf(stderr, "PiuLink Matte startup: native fallback (%s)\n", stage.UTF8String);
    if (self.fallback) self.fallback();
}

- (void)webView:(WKWebView *)webView didFailProvisionalNavigation:(WKNavigation *)navigation withError:(NSError *)error {
    if (navigation != _navigation) return;
    NSLog(@"PiuLink Matte load error: %@ %ld", error.domain, (long)error.code);
    [self activateFallback:@"navigation"];
}

- (void)webViewWebContentProcessDidTerminate:(WKWebView *)webView {
    [self activateFallback:@"WebContent process"];
    if (_retried) return;
    _retried = YES;
    _navigation = [self loadFileURL:_page allowingReadAccessToURL:_page];
}

- (void)receive:(WKScriptMessage *)message {
    if (!_loaded || !message.frameInfo.mainFrame || ![_page.absoluteURL isEqual:message.frameInfo.request.URL.absoluteURL] ||
        ![message.body isKindOfClass:NSDictionary.class]) return;
    NSDictionary *body = message.body;
    if (![_bridgeInstance isEqual:body[@"instance"]]) return;
    NSString *method = body[@"method"];
    NSArray *args = body[@"args"];
    if (![method isKindOfClass:NSString.class] || ![args isKindOfClass:NSArray.class]) return;
    NSNumber *count = PLMatteWebCommands()[method];
    if (!count || args.count != count.unsignedIntegerValue) return;
    for (id value in args) {
        if ([value isKindOfClass:NSString.class]) {
            if ([(NSString *)value length] > 2048) return;
        } else if (![value isKindOfClass:NSNumber.class]) {
            return;
        }
    }
    if (self.command) self.command(method, args);
}

- (void)callPage:(NSString *)source arguments:(NSDictionary *)args {
    if (!_loaded) return;
    [self callAsyncJavaScript:source arguments:args inFrame:nil inContentWorld:WKContentWorld.pageWorld completionHandler:nil];
}

- (void)applyInsets {
    [self callPage:@"window.onInsetsChanged(top, bottom);" arguments:@{
        @"top": @(MAX(24, _insets.top)), @"bottom": @(MAX(16, _insets.bottom))}];
}

- (void)updateSafeArea:(UIEdgeInsets)insets {
    if (UIEdgeInsetsEqualToEdgeInsets(insets, _insets)) return;
    _insets = insets;
    [self applyInsets];
}

- (void)updateSettings:(NSDictionary *)settings {
    _settings = [settings copy];
    [self callPage:@"window.plSetSettings(value);" arguments:@{@"value": settings}];
}

- (void)updateComputers:(NSArray<NSDictionary *> *)computers {
    if ([_computers isEqual:computers]) return;
    _computers = [computers copy];
    [self callPage:@"window.onComputersUpdated(value);" arguments:@{@"value": PLWebJSONString(computers)}];
}

- (void)selectComputer:(NSString *)identifier {
    _selectedComputer = [identifier copy];
    [self applySelectedComputer];
}

- (void)applySelectedComputer {
    if (!_selectedComputer.length || !_loaded) return;
    [self callPage:@"if (state.devices.some(device => device.uuid === id)) { "
                   "state.selectedUuid = id; renderHome(); }"
          arguments:@{@"id": _selectedComputer}];
}

- (void)updateApps:(NSDictionary *)apps {
    [self callPage:@"window.onAppsLoaded(value);" arguments:@{@"value": PLWebJSONString(apps)}];
}

- (void)updatePairing:(NSDictionary *)pairing {
    [self callPage:@"window.onPairingEvent(value);" arguments:@{@"value": PLWebJSONString(pairing)}];
}

- (void)updateConnecting:(BOOL)connecting message:(NSString *)message hostID:(NSString *)hostID {
    [self callPage:@"window.onConnectingState(connecting, message, device);" arguments:@{
        @"connecting": @(connecting), @"message": message ?: @"", @"device": hostID ?: @""}];
}

- (void)showAddressError:(NSString *)message {
    [self callPage:@"if (state.modal === 'new_conn') { state.addressError = error; renderModal(); }"
          arguments:@{@"error": message}];
}
- (void)closeNewConnection {
    [self callPage:@"if (state.modal === 'new_conn') closeModal();" arguments:@{}];
}
- (void)openNewConnection {
    [self callPage:@"openModal('new_conn');" arguments:@{}];
}

- (void)toast:(NSString *)message {
    [self callPage:@"window.onToast(message);" arguments:@{@"message": message ?: @""}];
}

- (BOOL)hasPage { return _loaded; }

- (BOOL)usesPage {
    return _loaded && self.window && !self.hidden;
}
@end

@implementation PLMatteWebMessageSink
- (void)userContentController:(WKUserContentController *)userContentController didReceiveScriptMessage:(WKScriptMessage *)message {
    [self.home receive:message];
}
@end

#endif
