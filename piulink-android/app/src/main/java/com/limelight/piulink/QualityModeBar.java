package com.limelight.piulink;

import android.animation.ArgbEvaluator;
import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.util.AttributeSet;
import android.view.View;
import android.widget.Button;
import android.widget.LinearLayout;
import androidx.core.content.ContextCompat;
import com.limelight.R;
import com.limelight.utils.FluidMotion;

/** Keeps real, individually focusable buttons above one moving AirBuddy capsule indicator. */
public final class QualityModeBar extends LinearLayout {
    private int ink;
    private int muted;
    private final Paint pill = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final ArgbEvaluator colors = new ArgbEvaluator();
    private final float maxRadius;
    private final FluidMotion.PairSpring spring;
    private int selected = -1;
    private float left, right;

    public QualityModeBar(Context context, AttributeSet attrs) {
        super(context, attrs);
        setWillNotDraw(false);
        pill.setColor(ContextCompat.getColor(context, R.color.piulink_blue));
        ink = ContextCompat.getColor(context, R.color.piulink_on_accent);
        muted = ContextCompat.getColor(context, R.color.piulink_text_secondary);
        maxRadius = 999 * getResources().getDisplayMetrics().density;
        spring = new FluidMotion.PairSpring(this, this::place);
    }

    void useLightSurface() {
        pill.setColor(ContextCompat.getColor(getContext(), R.color.piulink_blue));
        ink = ContextCompat.getColor(getContext(), R.color.piulink_on_accent);
        muted = ContextCompat.getColor(getContext(), R.color.piulink_text_secondary);
    }

    @Override public void onViewRemoved(View child) {
        super.onViewRemoved(child);
        stopMotion();
        selected = -1;
        left = right = 0;
    }

    public void select(int index, boolean animate) {
        if (index == selected) return;
        boolean hasStart = selected >= 0 && right > left;
        selected = index;
        for (int i = 0; i < getChildCount(); i++) getChildAt(i).setSelected(i == index);
        View target = getChildAt(index);
        if (target == null || target.getWidth() == 0) {
            stopMotion();
            left = right = 0;
            invalidate();
            return;
        }
        if (!animate || !hasStart || !isShown() || !MobilePageMotion.enabled(this)) {
            spring.snap(target.getLeft(), target.getRight());
            return;
        }

        spring.springTo(target.getLeft(), target.getRight(),
                FluidMotion.PILL_STIFFNESS, FluidMotion.PILL_DAMPING);
    }

    private void place(float start, float end) {
        left = start;
        right = end;
        for (int i = 0; i < getChildCount(); i++) {
            Button button = (Button) getChildAt(i);
            float center = (button.getLeft() + button.getRight()) / 2f;
            float edge = Math.min(center - left, right - center);
            float transition = Math.max(1f, button.getTextSize());
            float coverage = Math.max(0f, Math.min(1f, 0.5f + edge / transition));
            int color = (int) colors.evaluate(coverage, muted, ink);
            if (button.getCurrentTextColor() != color) button.setTextColor(color);
        }
        invalidate();
    }

    @Override protected void onLayout(boolean changed, int l, int t, int r, int b) {
        super.onLayout(changed, l, t, r, b);
        View target = getChildAt(selected);
        if (target != null && (changed || right <= left || !spring.isRunning())) {
            spring.snap(target.getLeft(), target.getRight());
        }
    }

    @Override protected void onDraw(Canvas canvas) {
        super.onDraw(canvas);
        View target = getChildAt(selected);
        if (target != null && right > left) {
            float r = Math.min(maxRadius, (target.getBottom() - target.getTop()) / 2f);
            canvas.drawRoundRect(left, target.getTop(), right, target.getBottom(), r, r, pill);
        }
    }

    private void stopMotion() {
        spring.stop();
    }

    @Override protected void onDetachedFromWindow() {
        stopMotion();
        super.onDetachedFromWindow();
    }
}
