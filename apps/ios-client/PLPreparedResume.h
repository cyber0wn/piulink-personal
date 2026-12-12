#pragma once

#import <Foundation/Foundation.h>

typedef NS_ENUM(NSInteger, PLPreparedResumeAction) {
    PLPreparedResumeReject,
    PLPreparedResumeExisting,
    PLPreparedResumeLaunch,
};

static inline PLPreparedResumeAction PLDecidePreparedResume(BOOL verified,
    NSString *state, NSString *currentApp, NSString *requestedApp, BOOL launchMatchesDisplay) {
    if (!verified || !requestedApp.length || [requestedApp isEqualToString:@"0"])
        return PLPreparedResumeReject;
    if ([state hasSuffix:@"_SERVER_BUSY"] && [currentApp isEqualToString:requestedApp])
        return PLPreparedResumeExisting;
    if ([state hasSuffix:@"_SERVER_FREE"] && [currentApp isEqualToString:@"0"] && launchMatchesDisplay)
        return PLPreparedResumeLaunch;
    return PLPreparedResumeReject;
}
