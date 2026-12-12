package com.limelight.binding.video;

import android.app.Activity;
import android.app.Instrumentation;
import android.content.Context;
import android.content.Intent;
import android.os.SystemClock;
import android.util.Base64;
import android.view.SurfaceHolder;
import android.view.SurfaceView;

import androidx.test.filters.SdkSuppress;
import androidx.test.platform.app.InstrumentationRegistry;

import com.limelight.PcView;
import com.limelight.nvstream.jni.MoonBridge;
import com.limelight.preferences.PreferenceConfiguration;

import org.junit.Test;

import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertTrue;

@SdkSuppress(minSdkVersion = 21, maxSdkVersion = 22)
public class LegacyFirstFrameDeviceTest {
    // One 128x96 solid red baseline H.264 IDR. Each value includes its Annex B start code.
    private static final String SPS = "AAAAAWdCwArZAg2wEQAAAwABAAADABSPEiZI";
    private static final String PPS = "AAAAAWjLg8sg";
    private static final String IDR = "AAAAAWWIhAS8RigACovHAAEo2OAAL60nJycnJycnXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXgA==";

    @Test public void renderedOutputNotifiesFirstFrameOnceOnLollipop() throws Exception {
        Instrumentation inst = InstrumentationRegistry.getInstrumentation();
        Context context = inst.getTargetContext();
        Activity activity = inst.startActivitySync(new Intent(context, PcView.class)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
        CountDownLatch surfaceReady = new CountDownLatch(1);
        CountDownLatch rendered = new CountDownLatch(1);
        AtomicInteger firstFrames = new AtomicInteger();
        SurfaceHolder[] holder = new SurfaceHolder[1];
        try {
            inst.runOnMainSync(() -> {
                SurfaceView view = new SurfaceView(activity);
                holder[0] = view.getHolder();
                holder[0].addCallback(new SurfaceHolder.Callback() {
                    public void surfaceCreated(SurfaceHolder h) { surfaceReady.countDown(); }
                    public void surfaceChanged(SurfaceHolder h, int format, int width, int height) {}
                    public void surfaceDestroyed(SurfaceHolder h) {}
                });
                activity.setContentView(view);
            });
            assertTrue("test Surface", surfaceReady.await(8, TimeUnit.SECONDS));
            MediaCodecHelper.initialize(context, "");
            PreferenceConfiguration prefs = PreferenceConfiguration.readPreferences(context);
            prefs.framePacing = PreferenceConfiguration.FRAME_PACING_MIN_LATENCY;
            MediaCodecDecoderRenderer decoder = new MediaCodecDecoderRenderer(activity, prefs,
                    error -> { throw new AssertionError(error); }, 0, false, false, "",
                    new PerfOverlayListener() {
                        public void onPerfUpdate(String text) {}
                        public void onVideoSizeRendered(int width, int height) {}
                        public void onVideoThroughputSample(int kbps, int lost, int frames, int rtt, long time) {}
                        public void onFirstVideoFrameRendered() {
                            firstFrames.incrementAndGet();
                            rendered.countDown();
                        }
                    });
            decoder.setRenderTarget(holder[0]);
            assertEquals(0, decoder.setup(MoonBridge.VIDEO_FORMAT_H264, 128, 96, 10));
            decoder.start();
            try {
                for (int frame = 1; frame <= 4; frame++) {
                    submit(decoder, SPS, MoonBridge.BUFFER_TYPE_SPS, frame);
                    submit(decoder, PPS, MoonBridge.BUFFER_TYPE_PPS, frame);
                    submit(decoder, IDR, MoonBridge.BUFFER_TYPE_PICDATA, frame);
                    SystemClock.sleep(50);
                }
                assertTrue("first decoded output to Surface", rendered.await(5, TimeUnit.SECONDS));
            } finally {
                decoder.stop();
                decoder.cleanup();
            }
            assertEquals(1, firstFrames.get());
        } finally {
            inst.runOnMainSync(activity::finish);
        }
    }

    private static void submit(MediaCodecDecoderRenderer decoder, String nal, int type, int frame) {
        byte[] data = Base64.decode(nal, Base64.DEFAULT);
        long now = SystemClock.uptimeMillis();
        assertEquals(MoonBridge.DR_OK, decoder.submitDecodeUnit(data, data.length, type, frame,
                MoonBridge.FRAME_TYPE_IDR, (char) 0, now, now));
    }
}
