// Included inside MainFrameViewController so the shared home can call the same
// pairing, discovery, app-selection, stream, and file-transfer paths as UIKit.
- (NSDictionary *)plWebSettings {
    TemporarySettings *prefs = [[[DataManager alloc] init] getSettings];
    NSUserDefaults *defaults = NSUserDefaults.standardUserDefaults;
    NSArray *codecs = @[@"auto", @"neverh265", @"forceh265", @"forceav1"];
    NSUInteger codec = prefs.preferredCodec;
    return @{
        @"resolution": [NSString stringWithFormat:@"%@x%@", prefs.width, prefs.height],
        @"fps": prefs.framerate.stringValue ?: @"60",
        @"maxFps": @(UIScreen.mainScreen.maximumFramesPerSecond),
        @"bitrateKbps": prefs.bitrate ?: @20000,
        @"autoBitrate": @(PLBitrateMode(defaults) != 0),
        @"smartDisplay": @([defaults boolForKey:@"PiuLink.MatteSmartDisplay"]),
        @"trackpad": @(!prefs.absoluteTouchMode),
        @"absMouse": @(prefs.absoluteTouchMode),
        @"localCursor": @([defaults boolForKey:@"PiuLink.MatteLocalCursor"]),
        @"hostAudio": @(prefs.playAudioOnPC),
        @"videoFormat": codec < codecs.count ? codecs[codec] : @"auto",
        @"hdr": @(prefs.enableHdr),
        @"perfOverlay": @(prefs.statsOverlay),
        @"transparent": @(!PLMatteSolid()),
        @"reducedMotion": @(PLMatteReducedMotion()),
        @"version": [NSBundle.mainBundle objectForInfoDictionaryKey:@"CFBundleShortVersionString"] ?: @"",
    };
}

- (void)plApplyWebPref:(NSString *)key value:(id)value {
    if (![key isKindOfClass:NSString.class]) return;
    NSString *stringValue = [value isKindOfClass:NSString.class] ? (NSString *)value :
        ([value isKindOfClass:NSNumber.class] ? [(NSNumber *)value stringValue] : nil);
    if (!stringValue) return;
    NSUserDefaults *defaults = NSUserDefaults.standardUserDefaults;
    BOOL flag = [value isKindOfClass:NSNumber.class] ? [(NSNumber *)value boolValue] : [stringValue isEqualToString:@"true"];
    NSDictionary *booleans = @{
        @"matte_transparent": PLMatteSolidPreference,
        @"matte_reduced_motion": PLMatteReducedMotionPreference,
        @"checkbox_smart_display": @"PiuLink.MatteSmartDisplay",
        @"checkbox_local_cursor": @"PiuLink.MatteLocalCursor",
    };
    NSString *preference = booleans[key];
    if (preference) {
        [defaults setBool:[key isEqualToString:@"matte_transparent"] ? !flag : flag forKey:preference];
        [_plHomeBackdrop refreshAppearance];
        [_plMatteWeb updateSettings:[self plWebSettings]];
        return;
    }
    if ([key isEqualToString:@"checkbox_auto_bitrate"]) {
        if (flag && PLBitrateMode(defaults) == 0) [defaults setInteger:1 forKey:PLBitrateModePreference];
        else if (!flag) [defaults setInteger:0 forKey:PLBitrateModePreference];
        [_plMatteWeb updateSettings:[self plWebSettings]];
        return;
    }
    DataManager *data = [DataManager new];
    TemporarySettings *prefs = [data getSettings];
    if ([key isEqualToString:@"list_resolution"]) {
        if (![@[@"1280x720", @"1920x1080", @"2560x1440", @"3840x2160"] containsObject:stringValue]) return;
        NSArray *parts = [stringValue componentsSeparatedByString:@"x"];
        prefs.width = @([parts[0] integerValue]);
        prefs.height = @([parts[1] integerValue]);
    } else if ([key isEqualToString:@"list_fps"]) {
        if (![@[@"30", @"60", @"90", @"120"] containsObject:stringValue]) return;
        prefs.framerate = @(MIN(stringValue.integerValue, UIScreen.mainScreen.maximumFramesPerSecond));
    } else if ([key isEqualToString:@"seekbar_bitrate_kbps"]) {
        prefs.bitrate = @(MAX(2000, MIN(150000, stringValue.integerValue)));
    } else if ([key isEqualToString:@"video_format"]) {
        NSArray *codecs = @[@"auto", @"neverh265", @"forceh265", @"forceav1"];
        NSUInteger index = [codecs indexOfObject:stringValue];
        if (index == NSNotFound) return;
        prefs.preferredCodec = (int)index;
    } else if ([key isEqualToString:@"checkbox_touchscreen_trackpad"]) prefs.absoluteTouchMode = !flag;
    else if ([key isEqualToString:@"checkbox_absolute_mouse_mode"]) prefs.absoluteTouchMode = flag;
    else if ([key isEqualToString:@"checkbox_host_audio"]) prefs.playAudioOnPC = flag;
    else if ([key isEqualToString:@"checkbox_enable_hdr"]) prefs.enableHdr = flag;
    else if ([key isEqualToString:@"checkbox_enable_perf_overlay"]) prefs.statsOverlay = flag;
    else return;

    [data saveSettingsWithBitrate:prefs.bitrate.integerValue framerate:prefs.framerate.integerValue
        height:prefs.height.integerValue width:prefs.width.integerValue audioConfig:prefs.audioConfig.integerValue
        onscreenControls:prefs.onscreenControls.integerValue optimizeGames:prefs.optimizeGames multiController:prefs.multiController
        swapABXYButtons:prefs.swapABXYButtons audioOnPC:prefs.playAudioOnPC preferredCodec:prefs.preferredCodec
        useFramePacing:prefs.useFramePacing enableHdr:prefs.enableHdr btMouseSupport:prefs.btMouseSupport
        absoluteTouchMode:prefs.absoluteTouchMode statsOverlay:prefs.statsOverlay];
    [_plMatteWeb updateSettings:[self plWebSettings]];
}

- (TemporaryHost *)plWebHost:(id)uuid {
    if (![uuid isKindOfClass:NSString.class] || ![uuid length] || [uuid length] > 128) return nil;
    @synchronized (hostList) {
        for (TemporaryHost *host in hostList) if ([host.uuid caseInsensitiveCompare:uuid] == NSOrderedSame) return host;
    }
    return nil;
}

- (void)plPublishWebHosts:(NSArray<TemporaryHost *> *)hosts {
    if (!_plMatteWeb) return;
#if TARGET_OS_SIMULATOR && DEBUG
    NSString *fixture = NSProcessInfo.processInfo.environment[@"PIULINK_MATTE_QA_FIXTURE"];
    if (fixture.length) {
        id devices = [NSJSONSerialization JSONObjectWithData:[fixture dataUsingEncoding:NSUTF8StringEncoding]
            options:0 error:nil];
        if ([devices isKindOfClass:NSArray.class]) { [_plMatteWeb updateComputers:devices]; return; }
    }
#endif
    NSMutableArray *rows = [NSMutableArray arrayWithCapacity:hosts.count];
    for (TemporaryHost *host in hosts) {
        if (!host.uuid.length || host.uuid.length > 128) continue;
        NSString *status = host.state == StateOnline ? @"ONLINE" : host.state == StateUnknown ? @"UNKNOWN" : @"OFFLINE";
        NSString *invite = [PiuLinkInvite savedLink:host.uuid];
        [rows addObject:@{
            @"uuid": host.uuid,
            @"name": host.name ?: @"",
            @"remark": PLHostRemark(host) ?: @"",
            @"activeAddress": host.activeAddress ?: @"",
            @"online": @(host.state == StateOnline),
            @"state": status,
            @"paired": @(host.pairState == PairStatePaired),
            @"hasCert": @(host.serverCert.length > 0),
            @"hasInvite": @(invite.length && ![PiuLinkInvite isLANOnly:invite]),
            @"runningGameId": @(host.currentGame.integerValue),
        }];
    }
    [_plMatteWeb updateComputers:rows];
    if (_plHostToReveal.length) {
        BOOL hasReveal = NO;
        for (NSDictionary *row in rows) {
            NSString *rowUuid = row[@"uuid"];
            if ([rowUuid isKindOfClass:NSString.class] && [rowUuid caseInsensitiveCompare:_plHostToReveal] == NSOrderedSame) {
                hasReveal = YES;
                break;
            }
        }
        if (hasReveal) {
            [_plMatteWeb selectComputer:_plHostToReveal];
            if ([_plMatteWeb usesPage]) _plHostToReveal = nil;
        }
    }
}

- (void)plWebCancelConnection {
    if (!_plWebRouteAttempt) return;
    [self plFinishWebConnection];
    _plResolvingRoute = NO;
    ++_plWebRouteGeneration;
    [_discMan startDiscovery];
    [self hideLoadingFrame:^{ [self showHostSelectionView]; }];
}

- (void)plFinishWebConnection {
    NSProgress *attempt = _plWebRouteAttempt;
    _plWebRouteAttempt = nil;
    if (attempt) {
        [attempt cancel];
        dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{
            [PiuLinkInvite closeForAttempt:attempt];
        });
    }
    if (_plWebAccessAttempt && _plWebAccessAttempt == attempt) {
        _plWebAccessAttempt = nil;
        _awaitingAccess = NO;
    }
    if (!_plWebConnectID.length) return;
    _plWebConnectID = nil;
    _plWebAccessAnswer = nil;
    [_plMatteWeb updatePairing:@{@"type":@"dismiss"}];
    [_plMatteWeb updateConnecting:NO message:nil hostID:nil];
}

- (void)plCompleteWebConnection {
    [PiuLinkInvite completeAttempt:_plWebRouteAttempt];
    _plWebRouteAttempt = nil;
    [self plFinishWebConnection];
}

- (PLDeviceAccessChallenge)plWebAccessChallengeForHost:(TemporaryHost *)host {
    if (![_plMatteWeb usesPage] || [_plWebConnectID caseInsensitiveCompare:host.uuid] != NSOrderedSame) return nil;
    NSProgress *attempt = _plWebRouteAttempt;
    __weak typeof(self) weakSelf = self;
    return ^(NSString *detail, PLDeviceAccessAnswer answer) {
        MainFrameViewController *owner = weakSelf;
        if (!owner || attempt.cancelled || owner->_plWebRouteAttempt != attempt || host != owner->_selectedHost) return;
        owner->_plWebAccessAnswer = answer;
        [owner->_plMatteWeb updatePairing:@{@"mode":@"access", @"title":PLHostDisplayName(host) ?: @"配对与授权",
            @"error":detail ?: @"", @"message":@"输入连接密码，或请电脑主人授权。"}];
    };
}

- (void)plRespondToWebAccess:(NSString *)command args:(NSArray *)args {
    PLDeviceAccessAnswer answer = _plWebAccessAnswer;
    if (!answer) return;
    BOOL approval = [command isEqualToString:@"requestOwnerApproval"];
    id password = args.firstObject;
    if (!approval && (![password isKindOfClass:NSString.class] || ![password length])) return;
    _plWebAccessAnswer = nil;
    answer(approval ? nil : password, approval, NO);
}

- (void)plWebConnectOnlineHost:(TemporaryHost *)host {
    _plPrivacyDisplayID = nil;
    _plWebConnectID = host.uuid;
    _plDesktopHostID = host.uuid;
    [_plMatteWeb updateConnecting:YES message:@"正在连接…" hostID:host.uuid];
    BOOL hostBusy = host.currentGame.length && ![host.currentGame isEqualToString:@"0"];
    if ([NSUserDefaults.standardUserDefaults boolForKey:@"PiuLink.MatteSmartDisplay"]) {
        if (hostBusy || ![self plCanChooseDisplayForHost:host]) {
            [self plFinishWebConnection];
            [_plMatteWeb toast:@"当前无法开启隔离隐私桌面。请检查主机能力或结束现有串流。"];
            return;
        }
        [self plShowPrivacyScreenForHost:host source:_plMatteWeb];
        return;
    }
    [self hostClicked:host view:_plMatteWeb];
}

- (void)plWebConnectHost:(TemporaryHost *)host p2pOnly:(BOOL)p2pOnly {
    if (_plResolvingRoute || _plWebConnectID.length) return;
    NSProgress *attempt = [NSProgress progressWithTotalUnitCount:0];
    _plWebRouteAttempt = attempt;
    if (p2pOnly) {
        _plWebConnectID = host.uuid;
        [_plMatteWeb updateConnecting:YES message:@"正在建立 P2P 连接…" hostID:host.uuid];
        [self plConnectHost:host usingRoute:nil p2pOnly:YES];
        return;
    }
    if ([_discMan canRecoverLANRouteForHost:host]) {
        _plWebConnectID = host.uuid;
        [_plMatteWeb updateConnecting:YES message:@"正在检查连接…" hostID:host.uuid];
        if (host.state != StateOnline && host.mac.length && ![host.mac isEqualToString:@"00:00:00:00:00:00"]) {
            dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{ [WakeOnLanManager wakeHost:host]; });
        }
        __weak typeof(self) weakSelf = self;
        [_discMan recoverLANRouteForHost:host attempt:attempt completion:^(BOOL reachable) {
            MainFrameViewController *owner = weakSelf;
            if (!owner || attempt.cancelled || owner->_plWebRouteAttempt != attempt) return;
            if (reachable) {
                [owner plWebConnectOnlineHost:host];
            } else {
                NSString *invite = [PiuLinkInvite savedLink:host.uuid];
                if (invite.length && ![PiuLinkInvite isLANOnly:invite]) {
                    [owner->_plMatteWeb updateConnecting:YES message:@"正在建立 P2P 连接…" hostID:host.uuid];
                    [owner plConnectHost:host usingRoute:nil p2pOnly:YES];
                } else {
                    [owner plFinishWebConnection];
                    [owner->_plMatteWeb toast:@"未收到已配对主机的有效响应。"];
                }
            }
        }];
        return;
    }
    if (host.state == StateOnline) {
        [self plWebConnectOnlineHost:host];
        return;
    }

    BOOL canWake = host.mac.length && ![host.mac isEqualToString:@"00:00:00:00:00:00"];
    if (canWake) dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{ [WakeOnLanManager wakeHost:host]; });
    NSString *address = [PiuLinkInvite savedLink:host.uuid] ?: host.activeAddress ?: host.localAddress ?: host.address;
    if (!address.length) {
        [self plFinishWebConnection];
        [_plMatteWeb toast:canWake ? @"已请求唤醒电脑。设备没有保存的连接路线。" : @"没有可用的连接路线。"];
        return;
    }

    NSString *expectedID = [host.uuid copy];
    _plWebConnectID = expectedID;
    NSUInteger generation = ++_plWebRouteGeneration;
    [_plMatteWeb updateConnecting:YES message:(canWake ? @"正在唤醒并检查连接…" : @"正在检查连接…") hostID:expectedID];

    __weak typeof(self) weakSelf = self;
    DiscoveryManager *discovery = _discMan;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        [discovery discoverHost:address expectedHostID:expectedID attempt:attempt withCallback:^(TemporaryHost *found, NSString *error) {
            dispatch_async(dispatch_get_main_queue(), ^{
                MainFrameViewController *owner = weakSelf;
                if (!owner || attempt.cancelled || generation != owner->_plWebRouteGeneration ||
                    owner->_plWebRouteAttempt != attempt) return;
                if (!found.uuid.length || [expectedID caseInsensitiveCompare:found.uuid] != NSOrderedSame) {
                    [owner plFinishWebConnection];
                    [owner->_plMatteWeb toast:found ? @"保存的路线返回了另一台主机。" : error ?: @"未收到有效的主机响应。"];
                    return;
                }
                [owner plWebConnectOnlineHost:found];
            });
        }];
    });
}

- (void)plWebLoadApps:(TemporaryHost *)host request:(id)request {
    if (![request isKindOfClass:NSString.class] || ![request length] || [request length] > 80) return;
    if (!_plWebAppsRequests) _plWebAppsRequests = [NSMutableDictionary dictionary];
    _plWebAppsRequests[host.uuid] = [request copy];
    if (host.state != StateOnline || host.pairState != PairStatePaired || !host.serverCert.length) {
        [_plMatteWeb updateApps:@{@"uuid":host.uuid, @"request":request, @"error":@"请先配对并连接这台电脑。"}];
        return;
    }
    __weak typeof(self) weakSelf = self;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        AppListResponse *response = [ConnectionHelper getAppListForHost:host];
        dispatch_async(dispatch_get_main_queue(), ^{
            MainFrameViewController *owner = weakSelf;
            if (!owner || ![owner->_plWebAppsRequests[host.uuid] isEqualToString:request]) return;
            [owner->_plWebAppsRequests removeObjectForKey:host.uuid];
            if ([owner plWebHost:host.uuid] != host) {
                [owner->_plMatteWeb updateApps:@{@"uuid":host.uuid, @"request":request, @"error":@"主机已更新，请重试。"}];
                return;
            }
            if (![response isStatusOk] || ![response getAppList]) {
                [owner->_plMatteWeb updateApps:@{@"uuid":host.uuid, @"request":request, @"error":response.statusMessage ?: @"无法读取应用列表。"}];
                return;
            }
            [owner updateApplist:[response getAppList] forHost:host];
            NSMutableArray *items = [NSMutableArray array];
            for (TemporaryApp *app in [host.appList.allObjects sortedArrayUsingSelector:@selector(compareName:)]) {
                if (app.hidden || app.id.integerValue <= 0) continue;
                [items addObject:@{@"id":@(app.id.integerValue), @"name":app.name ?: @"",
                    @"hdr":@(app.hdrSupported), @"running":@([app.id isEqualToString:host.currentGame])}];
            }
            [owner->_plMatteWeb updateApps:@{@"uuid":host.uuid, @"request":request, @"items":items}];
        });
    });
}

- (void)plWebCheckHost:(TemporaryHost *)host {
    NSString *route = host.activeAddress ?: host.localAddress ?: host.address;
    NSString *uuid = host.uuid;
    if (!route.length) { [_plMatteWeb toast:@"没有可检测的连接路线。"]; return; }
    __weak typeof(self) weakSelf = self;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        HttpManager *http = [[HttpManager alloc] initWithAddress:route httpsPort:host.httpsPort serverCert:host.serverCert];
        ServerInfoResponse *response = [ServerInfoResponse new];
        [http executeRequestSynchronously:[HttpRequest requestForResponse:response withUrlRequest:[http newHttpServerInfoRequest:true]]];
        NSString *identity = [[response getStringTag:TAG_UNIQUE_ID] trim];
        NSString *message = ![response isStatusOk] || !identity.length ? @"未收到有效的主机响应。" :
            ([identity caseInsensitiveCompare:uuid] == NSOrderedSame ? @"主机已响应，标识与所选主机一致。" : @"响应的主机与所选主机不符。");
        dispatch_async(dispatch_get_main_queue(), ^{
            MainFrameViewController *owner = weakSelf;
            if (owner) [owner->_plMatteWeb toast:message];
        });
    });
}

- (void)plReceiveMatteCommand:(NSString *)command args:(NSArray *)args {
    if (_plHome.hidden || _plHomePage.hidden || ![_plMatteWeb usesPage]) return;
    if ([command isEqualToString:@"setPref"]) { [self plApplyWebPref:args[0] value:args[1]]; return; }
    if ([command isEqualToString:@"openExternalUrl"]) {
        id value = args.firstObject;
        NSArray *allowed = @[PLCommunityGitHub, PLCommunityFeedback, PLCommunityBilibili, @"https://blog.atipiu.org/",
            @"https://github.com/ATIpiu/PiuLink-Community/issues/new/choose",
            @"https://www.xiaohongshu.com/user/profile/63610722000000001f01b8ac",
            @"https://www.douyin.com/user/MS4wLjABAAAAd4xTU3Y2zf-oWyxOcxvolhVusGsPYqmAVfRIlDwt38hJ6WEefz0eEJCE34MAHEtr"];
        if ([allowed containsObject:value]) [UIApplication.sharedApplication openURL:[NSURL URLWithString:value] options:@{} completionHandler:nil];
        return;
    }
    if ([command isEqualToString:@"addManual"]) {
        if (![args[0] isKindOfClass:NSString.class]) return;
        NSString *route = [args[0] trim];
        if ([PLDeviceAccess isPresentationLink:route]) {
            [_plMatteWeb closeNewConnection];
            [UIApplication.sharedApplication openURL:[NSURL URLWithString:route] options:@{} completionHandler:nil];
        } else if ([self plIsDirectRoute:route] || [PiuLinkInvite hostID:route].length) {
            [_plMatteWeb closeNewConnection];
            [self discoverEnteredHost:route];
        } else {
            [_plMatteWeb showAddressError:@"请输入有效的地址或完整的 PiuLink 邀请链接。"];
        }
        return;
    }
    if ([command isEqualToString:@"cancelConnect"] || [command isEqualToString:@"cancelPairing"]) { [self plWebCancelConnection]; return; }
    if ([command isEqualToString:@"submitAccessPassword"] || [command isEqualToString:@"requestOwnerApproval"]) {
        [self plRespondToWebAccess:command args:args];
        return;
    }
    if ([command isEqualToString:@"refreshDiscovery"]) { [_discMan resetDiscoveryState]; [_discMan startDiscovery]; [self plRefreshHostCards]; return; }
    if ([command isEqualToString:@"scanQr"]) { [self scanHostInvitation]; return; }
    if ([command isEqualToString:@"openHistory"]) { [self plShowHistory]; return; }
    if ([command isEqualToString:@"openSetupWizard"]) { [self plShowNewConnectionGuide]; return; }
    if ([command isEqualToString:@"openFullSettings"]) { [self plToggleSettings]; return; }
#ifndef PIULINK_APP_STORE
    if ([command isEqualToString:@"openUpdates"]) { PLCheckUpdate([self activeViewController]); return; }
#endif
    if ([command isEqualToString:@"openLogs"]) { PLConfirmDiagnosticUpload([self activeViewController]); return; }
    if ([command isEqualToString:@"openTailscale"]) {
        [UIApplication.sharedApplication openURL:[NSURL URLWithString:@"https://tailscale.com/download/ios"] options:@{} completionHandler:nil];
        return;
    }

    TemporaryHost *host = [self plWebHost:args.firstObject];
    if (!host) return;
    if ([command isEqualToString:@"connectDesktop"]) { [self plWebConnectHost:host p2pOnly:[args[1] boolValue]]; }
    else if ([command isEqualToString:@"openDeviceRoutes"]) [self plShowRoutesForHost:host];
    else if ([command isEqualToString:@"loadApps"]) [self plWebLoadApps:host request:args[1]];
    else if ([command isEqualToString:@"selectHost"]) {
        _plPreferredHomeHostID = [host.uuid copy];
        [_plMatteWeb selectComputer:host.uuid];
    }
    else if ([command isEqualToString:@"openAssistant"]) [self plWebCheckHost:host];
    else if ([command isEqualToString:@"setRemark"] && [args[1] isKindOfClass:NSString.class]) {
        NSString *key = PLHostRemarkKey(host);
        NSString *remark = PLCleanHostRemark(args[1]);
        if (remark.length) [NSUserDefaults.standardUserDefaults setObject:remark forKey:key];
        else [NSUserDefaults.standardUserDefaults removeObjectForKey:key];
        [self plRefreshHostCards];
    } else if ([command isEqualToString:@"removeComputer"]) {
        [_discMan removeHostFromDiscovery:host];
        [[[DataManager alloc] init] removeHost:host];
        [NSUserDefaults.standardUserDefaults removeObjectForKey:PLHostRemarkKey(host)];
        [NSUserDefaults.standardUserDefaults removeObjectForKey:[self plSavedRoutesKey:host]];
        [NSUserDefaults.standardUserDefaults removeObjectForKey:[self plRouteHistoryKey:host]];
        @synchronized (hostList) { [hostList removeObject:host]; }
        [self plRefreshHostCards];
    } else if ([command isEqualToString:@"wakeComputer"]) {
        if (!host.mac.length || [host.mac isEqualToString:@"00:00:00:00:00:00"]) { [_plMatteWeb toast:@"主机没有可用的网络唤醒地址。"]; return; }
        dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{ [WakeOnLanManager wakeHost:host]; });
        [_plMatteWeb toast:@"已请求唤醒电脑。"];
    } else if ([command isEqualToString:@"openSsh"]) {
        NSURL *url = [self plSSHURLForHost:host];
        if (url && [UIApplication.sharedApplication canOpenURL:url])
            [UIApplication.sharedApplication openURL:url options:@{} completionHandler:nil];
        else [_plMatteWeb toast:@"请先配对并通过直连访问电脑，并安装支持 SSH 链接的客户端。"];
    } else if ([command isEqualToString:@"sendFile"]) {
        if (host.state != StateOnline || host.pairState != PairStatePaired || !host.serverCert.length) {
            [_plMatteWeb toast:@"发送文件前请先配对并连接电脑。"];
            return;
        }
        PLPresentSendFile([self activeViewController], host, _plMatteWeb, ^uint16_t(NSString *uuid) {
            return [PiuLinkInvite fileTransferPortForHost:uuid];
        });
    } else if ([command isEqualToString:@"quitRunningApp"]) {
        TemporaryApp *running = [self findRunningApp:host];
        if (!running || !host.serverCert.length) { [_plMatteWeb toast:@"没有可退出的应用。"]; return; }
        _selectedHost = host;
        [self appLongClicked:running view:_plMatteWeb];
    } else if ([command isEqualToString:@"launchApp"] && [args[1] isKindOfClass:NSNumber.class] && host.serverCert.length) {
        for (TemporaryApp *app in host.appList) {
            if (app.id.integerValue == [args[1] integerValue] && !app.hidden && host.state == StateOnline) {
                _selectedHost = host;
                [self appClicked:app view:_plMatteWeb];
                return;
            }
        }
        [_plMatteWeb toast:@"应用已不可用，请刷新应用列表。"];
    }
}
