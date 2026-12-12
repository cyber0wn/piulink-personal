package com.limelight.utils;

import android.animation.ValueAnimator;
import android.app.AlertDialog;
import android.app.Dialog;
import android.content.Context;
import android.os.Build;
import android.os.Looper;
import android.provider.Settings;
import android.view.Choreographer;
import android.view.Gravity;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.ViewTreeObserver;
import android.view.Window;
import android.view.WindowManager;
import android.widget.ListView;

import com.limelight.R;

/**
 * iOS-grade 120Hz fluid spring physics (Hooke's Law: F = -k * (x - target) - c * v)
 * driven directly by {@link Choreographer} with zero external dependencies, plus
 * Android 12+ (API 31+) window backdrop blur for modals and sheets.
 */
public final class FluidMotion {
    public static final float MODAL_STIFFNESS = 430f;
    public static final float MODAL_DAMPING = 27f;

    public static final float PRESS_SCALE = 0.965f;
    public static final float PRESS_STIFFNESS = 500f;
    public static final float PRESS_DAMPING = 26f;

    public static final float PILL_STIFFNESS = 460f;
    public static final float PILL_DAMPING = 30f;

    private static final float REST_DISPLACEMENT = 0.0008f;
    private static final float REST_VELOCITY = 0.008f;
    private static final float MAX_SUBSTEP_SEC = 0.008f;
    private static final int MAX_SAFETY_FRAMES = 180;

    private FluidMotion() {
    }

    public static boolean isEnabled(Context context) {
        if (context == null || Looper.myLooper() != Looper.getMainLooper()) {
            return false;
        }
        try {
            if (Build.VERSION.SDK_INT >= 26) {
                return ValueAnimator.areAnimatorsEnabled();
            }
            return Settings.Global.getFloat(
                    context.getContentResolver(),
                    Settings.Global.ANIMATOR_DURATION_SCALE, 1f) > 0f;
        } catch (Throwable ignored) {
            return false;
        }
    }

    public static int dp(Context context, float value) {
        return Math.round(context.getResources().getDisplayMetrics().density * value);
    }

    static boolean deferLegacyDialogDecor(Dialog dialog, Runnable apply) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M || dialog.isShowing()) return false;
        // On Lollipop getDecorView() before AlertController.installContent() prevents
        // AlertDialog from requesting its window features during show().
        new android.os.Handler(Looper.getMainLooper()).post(() -> {
            if (dialog.isShowing()) apply.run();
        });
        return true;
    }

    /**
     * Enables real frosted backdrop blur (API 31+) and attaches an interruptible
     * 120Hz Apple-style modal spring entrance (scale 0.92 -> 1.0, translationY 14dp -> 0, alpha 0 -> 1)
     * plus tactile press springs on dialog action buttons.
     */
    public static void attachDialog(Dialog dialog) {
        if (dialog == null || deferLegacyDialogDecor(dialog, () -> attachDialog(dialog))) return;
        Context context = dialog.getContext();
        Window window = dialog.getWindow();
        if (window == null) return;

        applyWindowBlur(context, window);

        View decor = window.getDecorView();
        if (decor == null) return;
        if (Boolean.TRUE.equals(decor.getTag(R.id.fluid_dialog_attached_tag))) {
            return;
        }
        decor.setTag(R.id.fluid_dialog_attached_tag, Boolean.TRUE);

        // Disable linear window enter fade so our 120Hz Choreographer spring owns the entrance cleanly.
        if (UiHelper.isTouchscreenClient(context)) {
            window.setWindowAnimations(R.style.PiuLinkDialogAnimation);
        }

        final boolean[] entrancePlayed = {false};
        decor.getViewTreeObserver().addOnPreDrawListener(new ViewTreeObserver.OnPreDrawListener() {
            @Override
            public boolean onPreDraw() {
                if (!decor.getViewTreeObserver().isAlive()) return true;
                decor.getViewTreeObserver().removeOnPreDrawListener(this);
                if (entrancePlayed[0] || !dialog.isShowing()) return true;
                entrancePlayed[0] = true;

                wireDialogInteractiveSprings(dialog, decor);

                if (!isEnabled(context) || !decor.isAttachedToWindow()) {
                    resetTransform(decor);
                    return true;
                }

                int w = decor.getWidth();
                int h = decor.getHeight();
                int gravity = window.getAttributes().gravity;
                float pivotX = (gravity & Gravity.HORIZONTAL_GRAVITY_MASK) == Gravity.LEFT ? 0f
                        : (gravity & Gravity.HORIZONTAL_GRAVITY_MASK) == Gravity.RIGHT ? w : w * 0.5f;
                float pivotY = (gravity & Gravity.VERTICAL_GRAVITY_MASK) == Gravity.BOTTOM ? h : h * 0.5f;
                if (w > 0 && h > 0) {
                    decor.setPivotX(pivotX);
                    decor.setPivotY(pivotY);
                }

                float startTy = dp(context, 14f);
                SpringController spring = SpringController.of(decor);
                spring.snapScale(0.92f);
                spring.snapTranslation(0f, startTy);
                spring.snapAlpha(0f);
                spring.springTo(1f, 0f, 0f, 1f, MODAL_STIFFNESS, MODAL_DAMPING);
                return true;
            }
        });

        decor.post(() -> {
            if (dialog.isShowing()) {
                applyWindowBlur(context, window);
                wireDialogInteractiveSprings(dialog, decor);
            }
        });
    }

    public static void applyWindowBlur(Context context, Window window) {
        if (context == null || window == null) return;
        try {
            WindowManager.LayoutParams params = window.getAttributes();
            if (params.dimAmount <= 0f || Math.abs(params.dimAmount - 0.46f) < 0.01f) {
                params.dimAmount = 0.48f;
            }
            window.addFlags(WindowManager.LayoutParams.FLAG_DIM_BEHIND);
            if (Build.VERSION.SDK_INT >= 31) {
                window.addFlags(WindowManager.LayoutParams.FLAG_BLUR_BEHIND);
                params.setBlurBehindRadius(dp(context, 26));
                window.setAttributes(params);
                window.setBackgroundBlurRadius(dp(context, 32));
            } else {
                window.setAttributes(params);
            }
        } catch (Throwable ignored) {
            // Safe fallback on older OS builds, Robolectric, or OEM windows without blur support.
        }
    }

    private static void wireDialogInteractiveSprings(Dialog dialog, View root) {
        View close = root.findViewById(R.id.dialogClose);
        if (close != null) {
            installPressSpring(close);
        }
        if (dialog instanceof AlertDialog) {
            AlertDialog alert = (AlertDialog) dialog;
            int[] buttons = {
                    AlertDialog.BUTTON_POSITIVE,
                    AlertDialog.BUTTON_NEGATIVE,
                    AlertDialog.BUTTON_NEUTRAL
            };
            for (int id : buttons) {
                View btn = alert.getButton(id);
                if (btn != null) {
                    installPressSpring(btn);
                }
            }
            ListView listView = alert.getListView();
            if (listView != null) {
                installListRowSprings(listView);
            }
        }
    }

    public static void installListRowSprings(ListView listView) {
        if (listView == null) return;
        listView.setOnHierarchyChangeListener(new ViewGroup.OnHierarchyChangeListener() {
            @Override
            public void onChildViewAdded(View parent, View child) {
                if (child != null) {
                    installPressSpring(child, 0.978f);
                }
            }

            @Override
            public void onChildViewRemoved(View parent, View child) {
            }
        });
        for (int i = 0; i < listView.getChildCount(); i++) {
            View child = listView.getChildAt(i);
            if (child != null) {
                installPressSpring(child, 0.978f);
            }
        }
    }

    /**
     * Tactile press spring: ACTION_DOWN springs scale to 0.965f; ACTION_UP / ACTION_CANCEL
     * springs back to 1.0f with stiffness = 500, damping = 26. Never consumes touch events
     * so standard click, long-click, focus, and ripple feedback work identically.
     */
    public static void installPressSpring(View view) {
        installPressSpring(view, PRESS_SCALE);
    }

    public static void installPressSpring(View view, final float pressedScale) {
        if (view == null) return;
        if (Boolean.TRUE.equals(view.getTag(R.id.fluid_press_spring_tag))) {
            return;
        }
        view.setTag(R.id.fluid_press_spring_tag, Boolean.TRUE);
        view.setOnTouchListener((v, event) -> {
            if (!v.isEnabled() || !isEnabled(v.getContext()) || !v.isAttachedToWindow()) {
                return false;
            }
            int action = event.getActionMasked();
            if (action == MotionEvent.ACTION_DOWN) {
                if (v.getWidth() > 0 && v.getHeight() > 0) {
                    v.setPivotX(v.getWidth() * 0.5f);
                    v.setPivotY(v.getHeight() * 0.5f);
                }
                SpringController.of(v).springScale(pressedScale, PRESS_STIFFNESS, PRESS_DAMPING);
            } else if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) {
                SpringController.of(v).springScale(1f, PRESS_STIFFNESS, PRESS_DAMPING);
            }
            return false;
        });
    }

    /**
     * Smooth directional + vertical spring entrance when switching tabs or opening detail pages.
     */
    public static void animatePageEntrance(View page, int direction) {
        if (page == null) return;
        page.animate().cancel();
        Context context = page.getContext();
        if (!page.isAttachedToWindow() || !page.isShown() || !isEnabled(context)) {
            resetTransform(page);
            return;
        }
        if (page.getLayoutDirection() == View.LAYOUT_DIRECTION_RTL) {
            direction = -direction;
        }
        float dx = direction * dp(context, 12f);
        float dy = dp(context, 10f);
        SpringController spring = SpringController.of(page);
        spring.snapScale(1f);
        spring.snapTranslation(dx, dy);
        spring.snapAlpha(0f);
        spring.springTo(1f, 0f, 0f, 1f, 420f, 29f);

        if (page instanceof ViewGroup) {
            staggerChildren((ViewGroup) page, 0);
        }
    }

    /**
     * Subtle staggered spring entrance (alpha 0 -> 1, translationY 10dp -> 0) for cards/sections.
     */
    public static void staggerChildren(ViewGroup container, long baseDelayMs) {
        if (container == null) return;
        Context context = container.getContext();
        if (!container.isAttachedToWindow() || !isEnabled(context)) return;

        int animated = 0;
        for (int i = 0; i < container.getChildCount() && animated < 6; i++) {
            final View child = container.getChildAt(i);
            if (child == null || child.getVisibility() != View.VISIBLE) continue;
            long delay = baseDelayMs + animated * 22L;
            animated++;
            float startTy = dp(context, 10f);
            if (delay <= 0L) {
                SpringController sc = SpringController.of(child);
                sc.snapTranslation(0f, startTy);
                sc.snapAlpha(0f);
                sc.springTo(1f, 0f, 0f, 1f, 430f, 28f);
            } else {
                child.setAlpha(0f);
                child.setTranslationY(startTy);
                child.postDelayed(() -> {
                    if (!child.isAttachedToWindow() || !isEnabled(context)) {
                        resetTransform(child);
                        return;
                    }
                    SpringController sc = SpringController.of(child);
                    sc.snapTranslation(0f, startTy);
                    sc.snapAlpha(0f);
                    sc.springTo(1f, 0f, 0f, 1f, 430f, 28f);
                }, delay);
            }
        }
    }

    public static void animateReveal(View view) {
        if (view == null) return;
        Context context = view.getContext();
        if (!view.isAttachedToWindow() || !isEnabled(context)) {
            resetTransform(view);
            return;
        }
        SpringController sc = SpringController.of(view);
        sc.snapScale(0.97f);
        sc.snapTranslation(0f, dp(context, 8f));
        sc.snapAlpha(0f);
        sc.springTo(1f, 0f, 0f, 1f, MODAL_STIFFNESS, MODAL_DAMPING);
    }

    public static void resetTransform(View view) {
        if (view == null) return;
        Object tag = view.getTag(R.id.fluid_spring_tag);
        if (tag instanceof SpringController) {
            ((SpringController) tag).cancel();
        }
        view.setScaleX(1f);
        view.setScaleY(1f);
        view.setTranslationX(0f);
        view.setTranslationY(0f);
        view.setAlpha(1f);
    }

    /**
     * Reusable two-value 120Hz spring for custom-drawn indicators such as {@link com.limelight.piulink.QualityModeBar}.
     */
    public static final class PairSpring implements Choreographer.FrameCallback {
        public interface Listener {
            void onUpdate(float first, float second);
        }

        private final View host;
        private final Listener listener;
        private float x1, v1, target1;
        private float x2, v2, target2;
        private float stiffness = PILL_STIFFNESS;
        private float damping = PILL_DAMPING;
        private boolean running;
        private long lastFrameNanos;
        private int safetyFrames;

        public PairSpring(View host, Listener listener) {
            this.host = host;
            this.listener = listener;
        }

        public boolean isRunning() {
            return running;
        }

        public void snap(float first, float second) {
            stop();
            x1 = target1 = first;
            x2 = target2 = second;
            v1 = v2 = 0f;
            listener.onUpdate(x1, x2);
        }

        public void springTo(float first, float second, float stiffness, float damping) {
            this.target1 = first;
            this.target2 = second;
            this.stiffness = stiffness;
            this.damping = damping;
            if (!host.isAttachedToWindow() || !isEnabled(host.getContext())) {
                snap(first, second);
                return;
            }
            safetyFrames = 0;
            if (!running) {
                running = true;
                lastFrameNanos = 0L;
                Choreographer.getInstance().postFrameCallback(this);
            }
        }

        public void stop() {
            if (running) {
                running = false;
                try {
                    Choreographer.getInstance().removeFrameCallback(this);
                } catch (Throwable ignored) {
                }
            }
        }

        @Override
        public void doFrame(long frameTimeNanos) {
            if (!running) return;
            if (!host.isAttachedToWindow()) {
                snap(target1, target2);
                return;
            }
            float dt;
            if (lastFrameNanos == 0L) {
                dt = 1f / 120f;
            } else {
                dt = (frameTimeNanos - lastFrameNanos) * 1e-9f;
                if (dt <= 0.0005f) dt = 0.016f;
                else if (dt > 0.032f) dt = 0.032f;
            }
            lastFrameNanos = frameTimeNanos;
            safetyFrames++;

            int steps = Math.max(1, (int) Math.ceil(dt / MAX_SUBSTEP_SEC));
            float h = dt / steps;
            for (int i = 0; i < steps; i++) {
                float f1 = -stiffness * (x1 - target1) - damping * v1;
                v1 += f1 * h;
                x1 += v1 * h;

                float f2 = -stiffness * (x2 - target2) - damping * v2;
                v2 += f2 * h;
                x2 += v2 * h;
            }

            boolean settled = Math.abs(x1 - target1) < 0.35f && Math.abs(v1) < 3f
                    && Math.abs(x2 - target2) < 0.35f && Math.abs(v2) < 3f;
            if (settled || safetyFrames >= MAX_SAFETY_FRAMES) {
                snap(target1, target2);
                return;
            }
            listener.onUpdate(x1, x2);
            Choreographer.getInstance().postFrameCallback(this);
        }
    }

    private static final class SpringController implements Choreographer.FrameCallback, View.OnAttachStateChangeListener {
        private final View view;
        private float scale = 1f, scaleVel = 0f, targetScale = 1f;
        private float tx = 0f, txVel = 0f, targetTx = 0f;
        private float ty = 0f, tyVel = 0f, targetTy = 0f;
        private float alpha = 1f, alphaVel = 0f, targetAlpha = 1f;
        private float stiffness = MODAL_STIFFNESS;
        private float damping = MODAL_DAMPING;
        private boolean animateSpatial;
        private boolean animateAlpha;
        private boolean running;
        private long lastFrameNanos;
        private int safetyFrames;

        private SpringController(View view) {
            this.view = view;
            this.scale = view.getScaleX();
            this.tx = view.getTranslationX();
            this.ty = view.getTranslationY();
            this.alpha = view.getAlpha();
            view.addOnAttachStateChangeListener(this);
        }

        static SpringController of(View view) {
            Object existing = view.getTag(R.id.fluid_spring_tag);
            if (existing instanceof SpringController) {
                return (SpringController) existing;
            }
            SpringController created = new SpringController(view);
            view.setTag(R.id.fluid_spring_tag, created);
            return created;
        }

        void snapScale(float value) {
            scale = targetScale = value;
            scaleVel = 0f;
            view.setScaleX(value);
            view.setScaleY(value);
        }

        void snapTranslation(float x, float y) {
            tx = targetTx = x;
            ty = targetTy = y;
            txVel = tyVel = 0f;
            view.setTranslationX(x);
            view.setTranslationY(y);
        }

        void snapAlpha(float value) {
            alpha = targetAlpha = value;
            alphaVel = 0f;
            view.setAlpha(value);
        }

        void springScale(float nextScale, float k, float c) {
            targetScale = nextScale;
            stiffness = k;
            damping = c;
            safetyFrames = 0;
            startIfNeeded();
        }

        void springTo(float nextScale, float nextTx, float nextTy, float nextAlpha, float k, float c) {
            targetScale = nextScale;
            targetTx = nextTx;
            targetTy = nextTy;
            targetAlpha = nextAlpha;
            animateSpatial = true;
            animateAlpha = true;
            stiffness = k;
            damping = c;
            safetyFrames = 0;
            startIfNeeded();
        }

        private void startIfNeeded() {
            if (!running) {
                running = true;
                lastFrameNanos = 0L;
                Choreographer.getInstance().postFrameCallback(this);
            }
        }

        void cancel() {
            if (running) {
                running = false;
                try {
                    Choreographer.getInstance().removeFrameCallback(this);
                } catch (Throwable ignored) {
                }
            }
            scaleVel = txVel = tyVel = alphaVel = 0f;
            animateSpatial = false;
            animateAlpha = false;
        }

        private void finishAtTargets() {
            boolean hadSpatial = animateSpatial;
            boolean hadAlpha = animateAlpha;
            cancel();
            scale = targetScale;
            view.setScaleX(targetScale);
            view.setScaleY(targetScale);
            if (hadSpatial) {
                tx = targetTx;
                ty = targetTy;
                view.setTranslationX(targetTx);
                view.setTranslationY(targetTy);
            }
            if (hadAlpha) {
                alpha = targetAlpha;
                view.setAlpha(targetAlpha);
            }
        }

        @Override
        public void doFrame(long frameTimeNanos) {
            if (!running) return;
            if (!view.isAttachedToWindow()) {
                finishAtTargets();
                return;
            }
            float dt;
            if (lastFrameNanos == 0L) {
                dt = 1f / 120f;
            } else {
                dt = (frameTimeNanos - lastFrameNanos) * 1e-9f;
                if (dt <= 0.0005f) dt = 0.016f;
                else if (dt > 0.032f) dt = 0.032f;
            }
            lastFrameNanos = frameTimeNanos;
            safetyFrames++;

            int steps = Math.max(1, (int) Math.ceil(dt / MAX_SUBSTEP_SEC));
            float h = dt / steps;
            // Critically damped opacity channel prevents alpha overshoot > 1 or < 0.
            final float alphaK = 620f;
            final float alphaC = 50f;

            for (int i = 0; i < steps; i++) {
                float fs = -stiffness * (scale - targetScale) - damping * scaleVel;
                scaleVel += fs * h;
                scale += scaleVel * h;

                if (animateSpatial) {
                    float ftx = -stiffness * (tx - targetTx) - damping * txVel;
                    txVel += ftx * h;
                    tx += txVel * h;

                    float fty = -stiffness * (ty - targetTy) - damping * tyVel;
                    tyVel += fty * h;
                    ty += tyVel * h;
                }

                if (animateAlpha) {
                    float fa = -alphaK * (alpha - targetAlpha) - alphaC * alphaVel;
                    alphaVel += fa * h;
                    alpha += alphaVel * h;
                }
            }

            view.setScaleX(scale);
            view.setScaleY(scale);
            if (animateSpatial) {
                view.setTranslationX(tx);
                view.setTranslationY(ty);
            }
            if (animateAlpha) {
                view.setAlpha(Math.max(0f, Math.min(1f, alpha)));
            }

            boolean scaleDone = Math.abs(scale - targetScale) < REST_DISPLACEMENT
                    && Math.abs(scaleVel) < REST_VELOCITY;
            boolean spatialDone = !animateSpatial
                    || (Math.abs(tx - targetTx) < 0.35f && Math.abs(txVel) < 2.5f
                    && Math.abs(ty - targetTy) < 0.35f && Math.abs(tyVel) < 2.5f);
            boolean alphaDone = !animateAlpha
                    || (Math.abs(alpha - targetAlpha) < 0.005f && Math.abs(alphaVel) < 0.04f);

            if ((scaleDone && spatialDone && alphaDone) || safetyFrames >= MAX_SAFETY_FRAMES) {
                finishAtTargets();
                return;
            }

            Choreographer.getInstance().postFrameCallback(this);
        }

        @Override
        public void onViewAttachedToWindow(View v) {
        }

        @Override
        public void onViewDetachedFromWindow(View v) {
            finishAtTargets();
        }
    }
}
