package com.limelight.piulink;

import android.content.Context;
import android.content.SharedPreferences;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.RectF;
import android.util.DisplayMetrics;
import android.view.View;
import android.view.WindowManager;
import android.widget.CheckBox;
import android.widget.LinearLayout;
import android.widget.TextView;
import com.limelight.R;
import java.util.List;
import static com.limelight.piulink.StreamLayout.*;

final class StreamLayoutPreview extends LinearLayout {
    private final SharedPreferences prefs;
    private final DisplayMetrics screen = new DisplayMetrics();
    private final TextView caption;
    private final Diagram diagram;
    private final CheckBox keyboard;
    private StreamLayout editing;
    private int proposed;
    private final SharedPreferences.OnSharedPreferenceChangeListener changed = (p, k) -> refresh();

    StreamLayoutPreview(Context ctx, SharedPreferences prefs, boolean openKeyboard) {
        this(ctx, prefs, openKeyboard, false);
    }

    private StreamLayoutPreview(Context ctx, SharedPreferences prefs, boolean openKeyboard, boolean enlarged) {
        super(ctx);
        this.prefs = prefs;
        ((WindowManager)ctx.getSystemService(Context.WINDOW_SERVICE)).getDefaultDisplay().getRealMetrics(screen);
        setOrientation(VERTICAL);
        diagram = new Diagram(ctx);
        float panelHeight = enlarged ? heightDp() * .62f : Math.max(125, Math.min(238, heightDp() * .34f));
        addView(diagram, -1, Math.round(panelHeight * screen.density));
        caption = new TextView(ctx);
        addView(caption);
        keyboard = new CheckBox(ctx);
        keyboard.setText(R.string.preview_keyboard);
        keyboard.setChecked(openKeyboard);
        keyboard.setOnCheckedChangeListener((b, on) -> refresh());
        addView(keyboard);
        if (!enlarged) {
            diagram.setContentDescription(ctx.getString(R.string.preview_expand));
            diagram.setOnClickListener(v -> {
                StreamLayoutPreview full = new StreamLayoutPreview(ctx, prefs, keyboard.isChecked(), true);
                full.propose(editing, proposed);
                new com.limelight.utils.TouchDialog(ctx).setTitle(R.string.preview_expand).setView(full)
                        .setPositiveButton(android.R.string.ok, null).show();
            });
        }
        refresh();
    }

    void propose(StreamLayout field, int value) {
        editing = field;
        proposed = value;
        refresh();
    }

    @Override protected void onAttachedToWindow() {
        super.onAttachedToWindow();
        prefs.registerOnSharedPreferenceChangeListener(changed);
        refresh();
    }

    @Override protected void onDetachedFromWindow() {
        prefs.unregisterOnSharedPreferenceChangeListener(changed);
        super.onDetachedFromWindow();
    }

    private int value(StreamLayout field) { return field == editing ? proposed : field.read(prefs); }
    private boolean twoRows() { return prefs.getBoolean(TWO_ROWS, false); }
    private int keyRows() { return prefs.getBoolean(FUNCTION_ROW, true) ? 6 : 5; }
    private int keyHeight() {
        return keyboard.isChecked() ? 4 + keyRows() * (value(KB_KEY_HEIGHT) + 2 * value(KB_GAP)) : 0;
    }
    private boolean showsBar() {
        return barEnabled(prefs) && !(keyboard.isChecked() && prefs.getBoolean(HIDE_BAR, false));
    }
    private int barHeight() {
        return showsBar() ? 2 + (twoRows() ? 2 : 1) *
                (value(twoRows() ? DOUBLE_HEIGHT : SINGLE_HEIGHT) + 2 * value(BAR_GAP)) : 0;
    }
    private float heightDp() { return Math.min(screen.widthPixels, screen.heightPixels) / screen.density; }
    private void refresh() {
        int occupied = keyHeight() + barHeight() + (showsBar() ? value(BAR_BOTTOM) : 0);
        caption.setText(getResources().getString(R.string.preview_space, occupied, Math.min(100, Math.round(100 * occupied / heightDp()))));
        diagram.invalidate();
    }

    private final class Diagram extends View {
        private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final RectF rect = new RectF();
        Diagram(Context c) { super(c); }
        private void box(Canvas c, float x, float y, float w, float h, int color) {
            paint.setColor(color);
            rect.set(x, y, x+w, y+h);
            c.drawRoundRect(rect, 3, 3, paint);
        }
        private void key(Canvas c, String label, float x, float y, float w, float h, float font) {
            box(c,x,y,w,h,0xff34363C);
            paint.setColor(0xffF4F4F6);
            paint.setTextSize(font);
            paint.setTextAlign(Paint.Align.CENTER);
            paint.setTextScaleX(Math.min(1f, Math.max(1,w-2)/Math.max(1,paint.measureText(label))));
            c.drawText(label,x+w/2,y+(h-paint.ascent()-paint.descent())/2,paint);
            paint.setTextScaleX(1f);
        }
        @Override protected void onDraw(Canvas c) {
            float w = Math.max(screen.widthPixels, screen.heightPixels) / screen.density, h = heightDp();
            float scale = Math.min(getWidth()/w, getHeight()/h);
            c.save();
            c.translate((getWidth()-w*scale)/2,(getHeight()-h*scale)/2);
            c.scale(scale,scale);
            c.clipRect(0,0,w,h);
            box(c,0,0,w,h,0xff101113);
            box(c,w*.24f,h*.18f,w*.52f,h*.52f,0xff23252A);
            box(c,w*.24f,h*.18f,w*.52f,h*.045f,0xff383B43);
            int leftH=value(LEFT_HEIGHT), rightH=value(RIGHT_HEIGHT), rightW=value(RIGHT_WIDTH);
            key(c,"›",value(LEFT_INSET),(h-leftH)*value(LEFT_Y)/100,value(LEFT_WIDTH),leftH,22);
            float rightY = (h - rightH) * value(RIGHT_Y) / 100;
            key(c, "\u2328", w - rightW - value(RIGHT_INSET), rightY, rightW, rightH, 16);
            float cursor=value(CURSOR_SIZE)*0.19f;
            Path tip=new Path();
            tip.moveTo(w*.56f,h*.38f); tip.rLineTo(0,cursor); tip.rLineTo(cursor*.65f,-cursor*.35f); tip.close();
            paint.setColor(0xffF2F2F5); c.drawPath(tip,paint);
            if (keyboard.isChecked()) {
                float width=w*value(KB_WIDTH)/100, y=h-keyHeight()+2;
                for(int r=6-keyRows();r<6;r++) {
                    String[] row=PcKeyboardView.ROWS[r].split(" ");
                    float total=0;
                    for(String s:row) total+=PcKeyboardView.keyUnits(s);
                    float x=(w-width)/2+2, gap=value(KB_GAP);
                    for(String s:row) {
                        float cell=(width-4)*PcKeyboardView.keyUnits(s)/total;
                        key(c,PcKeyboardView.keyLabel(getResources(),s,false),x+gap,y+gap,
                                Math.max(0,cell-2*gap),value(KB_KEY_HEIGHT),value(KB_FONT));
                        x+=cell;
                    }
                    y+=value(KB_KEY_HEIGHT)+2*gap;
                }
            }
            if (showsBar()) {
                KeyboardCustomization keys=new KeyboardCustomization(prefs);
                List<String> actions=keys.shortcutOrder();
                int count=twoRows()?(actions.size()+1)/2:actions.size();
                int font=value(twoRows()?DOUBLE_FONT:BAR_FONT), gap=value(BAR_GAP);
                float y=h-keyHeight()-value(BAR_BOTTOM)-barHeight()+1;
                for(int start=0;start<actions.size();start+=count) {
                    int n=Math.min(count,actions.size()-start);
                    String[] labels=new String[n]; float[] widths=new float[n]; float total=0;
                    paint.setTextSize(font);
                    for(int i=0;i<n;i++) {
                        labels[i]=KeyboardCustomization.label(keys.chord(actions.get(start+i))).replace("ESCAPE","Esc").replace("TAB","Tab");
                        widths[i]=Math.max(30,paint.measureText(labels[i])+10); total+=widths[i];
                    }
                    float ratio=Math.min(1,Math.max(1,(w-8)*value(BAR_WIDTH)/100-2-2*gap*n)/total);
                    float x=(w-total*ratio-2*gap*n)/2;
                    int height=value(twoRows()?DOUBLE_HEIGHT:SINGLE_HEIGHT);
                    for(int i=0;i<n;i++) {
                        float width=widths[i]*ratio;
                        key(c,labels[i],x+gap,y+gap,width,height,font);
                        x+=width+2*gap;
                    }
                    y+=height+2*gap;
                }
            }
            c.restore();
        }
    }
}
