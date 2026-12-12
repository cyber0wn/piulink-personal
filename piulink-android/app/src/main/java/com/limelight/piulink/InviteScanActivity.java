package com.limelight.piulink;

import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.net.Uri;
import android.view.View;
import android.widget.Toast;

import com.google.zxing.BarcodeFormat;
import com.google.zxing.BinaryBitmap;
import com.google.zxing.DecodeHintType;
import com.google.zxing.MultiFormatReader;
import com.google.zxing.RGBLuminanceSource;
import com.google.zxing.Result;
import com.google.zxing.client.android.Intents;
import com.google.zxing.common.HybridBinarizer;
import com.journeyapps.barcodescanner.CaptureActivity;
import com.journeyapps.barcodescanner.DecoratedBarcodeView;
import com.limelight.R;
import com.limelight.utils.UiHelper;

import java.io.InputStream;
import java.util.Collections;
import java.util.EnumMap;
import java.util.Map;

public final class InviteScanActivity extends CaptureActivity {
    private static final int REQUEST_PICK_QR_IMAGE = 0x5152;
    private static final int MAX_DECODE_DIM = 1600;

    @Override protected void attachBaseContext(android.content.Context base) {
        super.attachBaseContext(base);
        applyOverrideConfiguration(UiHelper.themeOverride(base));
    }

    @Override protected DecoratedBarcodeView initializeContent() {
        UiHelper.setLocale(this);
        setContentView(R.layout.invite_scan);
        findViewById(R.id.scanBack).setOnClickListener(v -> finish());
        View gallery = findViewById(R.id.scanGallery);
        if (gallery != null) {
            gallery.setOnClickListener(v -> openGalleryPicker());
        }
        DecoratedBarcodeView camera = findViewById(R.id.inviteCamera);
        camera.getStatusView().setVisibility(View.GONE);
        return camera;
    }

    private void openGalleryPicker() {
        Intent pick = new Intent(Intent.ACTION_OPEN_DOCUMENT);
        pick.addCategory(Intent.CATEGORY_OPENABLE);
        pick.setType("image/*");
        try {
            startActivityForResult(pick, REQUEST_PICK_QR_IMAGE);
        } catch (Exception ignored) {
            Intent fallback = new Intent(Intent.ACTION_GET_CONTENT);
            fallback.setType("image/*");
            startActivityForResult(fallback, REQUEST_PICK_QR_IMAGE);
        }
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        if (requestCode == REQUEST_PICK_QR_IMAGE) {
            if (resultCode == RESULT_OK && data != null && data.getData() != null) {
                decodeFromGalleryAsync(data.getData());
            }
            return;
        }
        super.onActivityResult(requestCode, resultCode, data);
    }

    private void decodeFromGalleryAsync(Uri uri) {
        new Thread(() -> {
            String decoded = decodeQrUri(uri);
            runOnUiThread(() -> {
                if (isFinishing() || isDestroyed()) return;
                if (decoded != null && !decoded.isEmpty()) {
                    Intent result = new Intent();
                    result.putExtra(Intents.Scan.RESULT, decoded);
                    setResult(RESULT_OK, result);
                    finish();
                } else {
                    Toast.makeText(this, R.string.scan_gallery_no_qr, Toast.LENGTH_LONG).show();
                }
            });
        }, "piulink-qr-gallery").start();
    }

    private String decodeQrUri(Uri uri) {
        Bitmap bitmap = null;
        try {
            BitmapFactory.Options bounds = new BitmapFactory.Options();
            bounds.inJustDecodeBounds = true;
            try (InputStream in = getContentResolver().openInputStream(uri)) {
                if (in == null) return null;
                BitmapFactory.decodeStream(in, null, bounds);
            }
            if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return null;
            int sample = 1;
            while (Math.max(bounds.outWidth / sample, bounds.outHeight / sample) > MAX_DECODE_DIM) {
                sample *= 2;
            }
            BitmapFactory.Options opts = new BitmapFactory.Options();
            opts.inSampleSize = sample;
            opts.inPreferredConfig = Bitmap.Config.ARGB_8888;
            try (InputStream in = getContentResolver().openInputStream(uri)) {
                if (in == null) return null;
                bitmap = BitmapFactory.decodeStream(in, null, opts);
            }
            if (bitmap == null) return null;
            int w = bitmap.getWidth();
            int h = bitmap.getHeight();
            int[] pixels = new int[w * h];
            bitmap.getPixels(pixels, 0, w, 0, 0, w, h);
            RGBLuminanceSource source = new RGBLuminanceSource(w, h, pixels);
            BinaryBitmap binary = new BinaryBitmap(new HybridBinarizer(source));
            Map<DecodeHintType, Object> hints = new EnumMap<>(DecodeHintType.class);
            hints.put(DecodeHintType.POSSIBLE_FORMATS, Collections.singletonList(BarcodeFormat.QR_CODE));
            hints.put(DecodeHintType.TRY_HARDER, Boolean.TRUE);
            MultiFormatReader reader = new MultiFormatReader();
            reader.setHints(hints);
            Result result = reader.decodeWithState(binary);
            return result != null ? result.getText() : null;
        } catch (Exception ignored) {
            return null;
        } finally {
            if (bitmap != null) bitmap.recycle();
        }
    }
}
