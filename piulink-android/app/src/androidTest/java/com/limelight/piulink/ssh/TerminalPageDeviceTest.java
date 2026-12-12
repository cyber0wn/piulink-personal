package com.limelight.piulink.ssh;

import android.app.Instrumentation;
import android.content.Intent;
import android.os.SystemClock;
import android.view.View;
import android.view.ViewGroup;
import android.webkit.WebView;

import androidx.test.platform.app.InstrumentationRegistry;

import org.junit.After;
import org.junit.Before;
import org.junit.Test;

import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;

import static org.junit.Assert.*;

public class TerminalPageDeviceTest {
    private Instrumentation instrumentation;
    private TerminalActivity activity;
    private WebView web;

    @Before public void openTerminalPage() throws Exception {
        instrumentation = InstrumentationRegistry.getInstrumentation();
        activity = (TerminalActivity) instrumentation.startActivitySync(
                new Intent(instrumentation.getTargetContext(), TerminalActivity.class)
                        .putExtra("host", "127.0.0.1").putExtra("user", "terminal-test").putExtra("port", 9)
                        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
        instrumentation.runOnMainSync(() -> web = findWebView(activity.findViewById(android.R.id.content)));
        assertNotNull(web);
        waitFor("location.pathname === '/terminal/index.html' && typeof window.receive === 'function' && term.rows >= 8");
    }

    @After public void closeTerminalPage() {
        if (activity != null) instrumentation.runOnMainSync(activity::finish);
    }

    @Test public void sshFramesPreserveSplitChineseCharacter() throws Exception {
        evaluate("window.receive('5oA=',1); window.receive('gEE=',2)");
        waitFor("term.buffer.active.getLine(0).translateToString(true) === '怀A'");
    }

    @Test public void horizontalMovementStaysOnTheCurrentOriginModeRow() throws Exception {
        evaluate("window.receive(btoa('\\x1b[3;8r\\x1b[?6h\\x1b[2;2H'),1)");
        waitFor("term.buffer.active.cursorX === 1 && term.buffer.active.cursorY === 3");
        evaluate("window.receive(btoa('\\x1b[C'),2)");
        waitFor("term.buffer.active.cursorX === 2 && term.buffer.active.cursorY === 3");
    }

    @Test public void resizingTheTerminalViewportKeepsTheSelectionCleared() throws Exception {
        evaluate("window.receive(btoa('abcd'),1)");
        waitFor("term.buffer.active.getLine(0).translateToString(true) === 'abcd'");
        evaluate("term.select(0,0,2)");
        String overlayCount = "document.querySelector('.xterm-selection').children.length";
        waitFor("term.getSelection() === 'ab' && " + overlayCount + " > 0");
        evaluate("term.clearSelection()");
        waitFor("!term.hasSelection() && " + overlayCount + " === 0");
        // Exercise the page's ResizeObserver and FitAddon through an actual layout change.
        evaluate("window.startCols=term.cols; document.getElementById('terminal').style.width='75%'");
        waitFor("term.cols < window.startCols");
        evaluate("window.paintDone=false; requestAnimationFrame(()=>requestAnimationFrame(()=>window.paintDone=true))");
        waitFor("window.paintDone");
        assertEquals("true", evaluate("!term.hasSelection() && " + overlayCount + " === 0"));
    }

    private void waitFor(String condition) throws InterruptedException {
        long deadline = SystemClock.elapsedRealtime() + 10000;
        do {
            if ("true".equals(evaluate(condition))) return;
            SystemClock.sleep(50);
        } while (SystemClock.elapsedRealtime() < deadline);
        fail("Timed out waiting for " + condition);
    }

    private String evaluate(String script) throws InterruptedException {
        CountDownLatch complete = new CountDownLatch(1);
        AtomicReference<String> result = new AtomicReference<>();
        instrumentation.runOnMainSync(() -> web.evaluateJavascript(script, value -> {
            result.set(value);
            complete.countDown();
        }));
        assertTrue("WebView did not complete script", complete.await(5, TimeUnit.SECONDS));
        return result.get();
    }

    private static WebView findWebView(View view) {
        if (view instanceof WebView) return (WebView) view;
        if (view instanceof ViewGroup) {
            ViewGroup group = (ViewGroup) view;
            for (int i = 0; i < group.getChildCount(); ++i) {
                WebView result = findWebView(group.getChildAt(i));
                if (result != null) return result;
            }
        }
        return null;
    }
}
