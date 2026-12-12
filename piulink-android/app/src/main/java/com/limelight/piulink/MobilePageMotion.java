package com.limelight.piulink;

import android.view.View;

import com.limelight.utils.FluidMotion;

/** Touch navigation feedback; page changes and focus are applied before the 120Hz spring animation. */
final class MobilePageMotion {
    static boolean enabled(View view) {
        return view != null && FluidMotion.isEnabled(view.getContext());
    }

    static void enter(View page, int direction) {
        FluidMotion.animatePageEntrance(page, direction);
    }

    private MobilePageMotion() { }
}
