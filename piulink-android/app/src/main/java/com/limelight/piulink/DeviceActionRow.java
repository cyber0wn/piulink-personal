package com.limelight.piulink;

import android.content.Context;
import android.util.AttributeSet;
import android.view.View;
import android.widget.LinearLayout;

/**
 * Harmonious multi-row capsule flow layout: keeps the Pearl primary capsule (`进入桌面`)
 * and frosted Control-Center pills (`隐私屏`, `应用库`) side-by-side when space permits,
 * and wraps gracefully to compact capsule rows on narrower handsets without stretching
 * `进入桌面` into an oversized full-width bar.
 */
public final class DeviceActionRow extends LinearLayout {
    public DeviceActionRow(Context context, AttributeSet attrs) {
        super(context, attrs);
    }

    @Override
    protected void onMeasure(int widthMeasureSpec, int heightMeasureSpec) {
        int densityGap = Math.round(10 * getResources().getDisplayMetrics().density);
        int padL = getPaddingLeft();
        int padR = getPaddingRight();
        int padT = getPaddingTop();
        int padB = getPaddingBottom();

        int widthMode = MeasureSpec.getMode(widthMeasureSpec);
        int specSize = MeasureSpec.getSize(widthMeasureSpec);
        int maxContentWidth = widthMode == MeasureSpec.UNSPECIFIED
                ? Integer.MAX_VALUE
                : Math.max(0, specSize - padL - padR);

        int childWidthSpec = maxContentWidth == Integer.MAX_VALUE
                ? MeasureSpec.makeMeasureSpec(0, MeasureSpec.UNSPECIFIED)
                : MeasureSpec.makeMeasureSpec(maxContentWidth, MeasureSpec.AT_MOST);
        int childHeightSpec = MeasureSpec.makeMeasureSpec(0, MeasureSpec.UNSPECIFIED);

        int lineWidth = 0;
        int lineHeight = 0;
        int maxLineWidth = 0;
        int totalHeight = 0;
        int visible = 0;

        for (int i = 0; i < getChildCount(); i++) {
            View child = getChildAt(i);
            if (child.getVisibility() == GONE) continue;
            child.measure(childWidthSpec, childHeightSpec);
            int cw = child.getMeasuredWidth();
            int ch = child.getMeasuredHeight();

            if (lineWidth > 0 && lineWidth + densityGap + cw > maxContentWidth) {
                maxLineWidth = Math.max(maxLineWidth, lineWidth);
                totalHeight += (totalHeight > 0 ? densityGap : 0) + lineHeight;
                lineWidth = cw;
                lineHeight = ch;
            } else {
                lineWidth += (lineWidth > 0 ? densityGap : 0) + cw;
                lineHeight = Math.max(lineHeight, ch);
            }
            visible++;
        }

        if (visible == 0) {
            int outW = widthMode == MeasureSpec.EXACTLY ? specSize : 0;
            setMeasuredDimension(outW, 0);
            return;
        }

        maxLineWidth = Math.max(maxLineWidth, lineWidth);
        totalHeight += (totalHeight > 0 ? densityGap : 0) + lineHeight + padT + padB;

        int measuredWidth = widthMode == MeasureSpec.EXACTLY
                ? specSize
                : Math.min(maxContentWidth == Integer.MAX_VALUE ? Integer.MAX_VALUE : specSize,
                maxLineWidth + padL + padR);
        setMeasuredDimension(measuredWidth, resolveSize(totalHeight, heightMeasureSpec));
    }

    @Override
    protected void onLayout(boolean changed, int l, int t, int r, int b) {
        int densityGap = Math.round(10 * getResources().getDisplayMetrics().density);
        int width = r - l;
        int padL = getPaddingLeft();
        int padR = getPaddingRight();
        int padT = getPaddingTop();
        int maxContentWidth = Math.max(0, width - padL - padR);
        boolean rtl = getLayoutDirection() == LAYOUT_DIRECTION_RTL;

        int count = getChildCount();
        int index = 0;
        int y = padT;

        while (index < count) {
            int rowStart = index;
            int lineWidth = 0;
            int lineHeight = 0;
            int rowItems = 0;

            while (index < count) {
                View child = getChildAt(index);
                if (child.getVisibility() == GONE) {
                    index++;
                    continue;
                }
                int cw = child.getMeasuredWidth();
                int ch = child.getMeasuredHeight();
                if (rowItems > 0 && lineWidth + densityGap + cw > maxContentWidth) {
                    break;
                }
                lineWidth += (rowItems > 0 ? densityGap : 0) + cw;
                lineHeight = Math.max(lineHeight, ch);
                rowItems++;
                index++;
            }

            if (rowItems == 0) break;

            int x = 0;
            for (int i = rowStart; i < index; i++) {
                View child = getChildAt(i);
                if (child.getVisibility() == GONE) continue;
                int cw = child.getMeasuredWidth();
                int ch = child.getMeasuredHeight();
                int childTop = y + (lineHeight - ch) / 2;
                int childLeft = rtl ? (width - padR - x - cw) : (padL + x);
                child.layout(childLeft, childTop, childLeft + cw, childTop + ch);
                x += cw + densityGap;
            }
            y += lineHeight + densityGap;
        }
    }
}
