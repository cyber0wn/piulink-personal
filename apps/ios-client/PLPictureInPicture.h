#pragma once

#import <AVKit/AVKit.h>

static NSString *const PLPictureInPicturePreference = @"PiuLink.PictureInPictureOnBackground";

static inline BOOL PLPictureInPictureOnBackground(void) {
    NSUserDefaults *defaults = NSUserDefaults.standardUserDefaults;
    return [defaults objectForKey:PLPictureInPicturePreference] == nil ||
        [defaults boolForKey:PLPictureInPicturePreference];
}
