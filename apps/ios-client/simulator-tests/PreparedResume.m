#import "../PLPreparedResume.h"
#include <stdio.h>

static void Require(BOOL condition, const char *description) {
    if (!condition) {
        fprintf(stderr, "FAIL %s\n", description);
        exit(1);
    }
    printf("PASS %s\n", description);
}

int main(void) {
    @autoreleasepool {
        NSString *busy = @"SUNSHINE_SERVER_BUSY";
        NSString *idle = @"SUNSHINE_SERVER_FREE";
        NSString *desktop = @"881448767";
        Require(PLDecidePreparedResume(YES, busy, desktop, desktop, NO) == PLPreparedResumeExisting,
            "a verified active request for the same app keeps its prepared display");
        Require(PLDecidePreparedResume(YES, idle, @"0", desktop, YES) == PLPreparedResumeLaunch,
            "a verified idle host can use the same compatible lease for a fresh launch");
        Require(PLDecidePreparedResume(YES, idle, @"0", desktop, NO) == PLPreparedResumeReject,
            "an idle host cannot use a lease for a different or private display");
        Require(PLDecidePreparedResume(YES, busy, @"2", desktop, YES) == PLPreparedResumeReject,
            "the client cannot resume a different app");
        Require(PLDecidePreparedResume(NO, idle, @"0", desktop, YES) == PLPreparedResumeReject &&
                PLDecidePreparedResume(NO, busy, desktop, desktop, YES) == PLPreparedResumeReject,
            "unverified server status cannot choose launch or resume");
        Require(PLDecidePreparedResume(YES, idle, desktop, desktop, YES) == PLPreparedResumeReject &&
                PLDecidePreparedResume(YES, busy, @"0", desktop, YES) == PLPreparedResumeReject &&
                PLDecidePreparedResume(YES, @"unknown", @"0", desktop, YES) == PLPreparedResumeReject &&
                PLDecidePreparedResume(YES, busy, nil, desktop, YES) == PLPreparedResumeReject &&
                PLDecidePreparedResume(YES, idle, @"0", nil, YES) == PLPreparedResumeReject,
            "missing or inconsistent session fields are rejected");
    }
    return 0;
}
