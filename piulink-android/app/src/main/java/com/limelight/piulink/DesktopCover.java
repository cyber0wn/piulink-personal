package com.limelight.piulink;

import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.view.PixelCopy;
import android.view.SurfaceView;
import android.widget.ImageView;
import android.widget.Toast;
import com.limelight.R;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.util.UUID;

public final class DesktopCover {
    private DesktopCover() {}

    private static File file(Context context, String id) {
        if (id == null) return null;
        try { return new File(context.getCacheDir(), "desktop-" + UUID.fromString(id) + ".jpg"); }
        catch (IllegalArgumentException invalid) { return null; }
    }

    public static void bind(Context context, String id, ImageView view) {
        File file = file(context, id);
        String key = file != null && file.isFile() ? file.getName() + file.lastModified() : "";
        if (key.equals(view.getTag())) return;
        Bitmap image = key.isEmpty() ? null : BitmapFactory.decodeFile(file.getPath());
        if (image == null) view.setImageResource(R.drawable.lunar_horizon);
        else view.setImageBitmap(image);
        view.setTag(key);
    }

    public static void remove(Context context, String id) {
        File file = file(context, id);
        if (file != null) new android.util.AtomicFile(file).delete();
    }

    public static void save(Context context, String id, SurfaceView surface) {
        File file = file(context, id);
        if (file == null || Build.VERSION.SDK_INT < 24 || surface.getWidth() == 0 ||
                !surface.getHolder().getSurface().isValid()) {
            Toast.makeText(context, R.string.cover_failed, Toast.LENGTH_SHORT).show();
            return;
        }
        int height = Math.max(1, Math.min(720, 480 * surface.getHeight() / surface.getWidth()));
        Bitmap frame = Bitmap.createBitmap(480, height, Bitmap.Config.ARGB_8888);
        try {
            PixelCopy.request(surface, frame, result -> {
                boolean saved = false;
                if (result == PixelCopy.SUCCESS) {
                    android.util.AtomicFile target = new android.util.AtomicFile(file);
                    FileOutputStream output = null;
                    try {
                        output = target.startWrite();
                        if (!frame.compress(Bitmap.CompressFormat.JPEG, 82, output)) throw new IOException();
                        target.finishWrite(output);
                        saved = true;
                    } catch (IOException error) { target.failWrite(output); }
                }
                frame.recycle();
                Toast.makeText(context, saved ? R.string.cover_saved : R.string.cover_failed, Toast.LENGTH_SHORT).show();
            }, new Handler(Looper.getMainLooper()));
        } catch (IllegalArgumentException unavailable) {
            frame.recycle();
            Toast.makeText(context, R.string.cover_failed, Toast.LENGTH_SHORT).show();
        }
    }
}
