package com.limelight;

import androidx.core.content.ContextCompat;


import com.limelight.utils.TouchDialog;

import com.limelight.binding.PlatformBinding;
import com.limelight.binding.audio.AndroidAudioRenderer;
import com.limelight.binding.input.ControllerHandler;
import com.limelight.binding.input.KeyboardTranslator;
import com.limelight.binding.input.capture.InputCaptureManager;
import com.limelight.binding.input.capture.InputCaptureProvider;
import com.limelight.binding.input.touch.AbsoluteTouchContext;
import com.limelight.binding.input.touch.RelativeTouchContext;
import com.limelight.binding.input.driver.UsbDriverService;
import com.limelight.binding.input.evdev.EvdevListener;
import com.limelight.binding.input.touch.TouchContext;
import com.limelight.binding.input.virtual_controller.VirtualController;
import com.limelight.binding.video.CrashListener;
import com.limelight.binding.video.MediaCodecDecoderRenderer;
import com.limelight.binding.video.MediaCodecHelper;
import com.limelight.binding.video.PerfOverlayListener;
import com.limelight.nvstream.NvConnection;
import com.limelight.nvstream.NvConnectionListener;
import com.limelight.nvstream.StreamConfiguration;
import com.limelight.nvstream.http.ComputerDetails;
import com.limelight.nvstream.http.NvApp;
import com.limelight.nvstream.http.NvHTTP;
import com.limelight.nvstream.input.ControllerPacket;
import com.limelight.nvstream.input.KeyboardPacket;
import com.limelight.nvstream.input.MouseButtonPacket;
import com.limelight.nvstream.jni.MoonBridge;
import com.limelight.preferences.GlPreferences;
import com.limelight.preferences.PreferenceConfiguration;
import com.limelight.piulink.AutoBitrateManager;
import com.limelight.piulink.AutoCodecPolicy;
import com.limelight.piulink.MonitorSelection;
import com.limelight.piulink.StreamViewport;
import com.limelight.piulink.StreamLayout;
import com.limelight.piulink.NetworkPathClassifier;
import com.limelight.piulink.P2pReconnectPolicy;
import com.limelight.computers.DirectInviteTunnel;
import com.limelight.piulink.ShortcutRailConfiguration;
import com.limelight.piulink.ShortcutChord;
import com.limelight.ui.GameGestures;
import com.limelight.ui.StreamView;
import com.limelight.utils.Dialog;
import com.limelight.utils.NetHelper;
import com.limelight.utils.ServerHelper;
import com.limelight.utils.ShortcutHelper;
import com.limelight.utils.SpinnerDialog;
import com.limelight.utils.UiHelper;

import android.annotation.SuppressLint;
import android.annotation.TargetApi;
import android.app.Activity;
import com.limelight.utils.ThemedActivity;
import android.app.AlertDialog;
import android.app.PictureInPictureParams;
import android.app.Service;
import android.content.ComponentName;
import android.content.Context;
import com.limelight.piulink.RemoteMicrophone;
import android.content.Intent;
import android.content.ServiceConnection;
import android.content.SharedPreferences;
import android.content.pm.ActivityInfo;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.graphics.Point;
import android.graphics.Rect;
import android.hardware.input.InputManager;
import android.media.AudioManager;
import android.net.ConnectivityManager;
import android.net.wifi.WifiManager;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.SystemClock;
import android.util.Rational;
import android.view.Display;
import android.view.FocusFinder;
import android.view.InputDevice;
import android.view.HapticFeedbackConstants;
import android.view.KeyCharacterMap;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.View;
import android.view.ViewGroup;
import android.view.View.OnGenericMotionListener;
import android.view.View.OnSystemUiVisibilityChangeListener;
import android.view.View.OnTouchListener;
import android.view.ViewTreeObserver;
import android.view.Window;
import android.view.WindowManager;
import android.view.animation.DecelerateInterpolator;
import android.widget.FrameLayout;
import android.view.inputmethod.InputMethodManager;
import android.widget.GridLayout;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import android.widget.Toast;

import java.io.ByteArrayInputStream;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.net.InetAddress;
import java.security.cert.CertificateException;
import java.security.cert.CertificateFactory;
import java.security.cert.X509Certificate;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;


public class Game extends ThemedActivity implements SurfaceHolder.Callback,
        OnGenericMotionListener, OnTouchListener, NvConnectionListener, EvdevListener,
        OnSystemUiVisibilityChangeListener, GameGestures, StreamView.InputCallbacks,
        PerfOverlayListener, UsbDriverService.UsbDriverStateListener, View.OnKeyListener {
    private int lastButtonState = 0;

    // Only 2 touches are supported
    private final TouchContext[] touchContextMap = new TouchContext[2];

    private static final int REFERENCE_HORIZ_RES = 1280;
    private static final int REFERENCE_VERT_RES = 720;

    private static final int STYLUS_DOWN_DEAD_ZONE_DELAY = 100;
    private static final int STYLUS_DOWN_DEAD_ZONE_RADIUS = 20;

    private static final int STYLUS_UP_DEAD_ZONE_DELAY = 150;
    private static final int STYLUS_UP_DEAD_ZONE_RADIUS = 50;

    private ControllerHandler controllerHandler;
    private KeyboardTranslator keyboardTranslator;
    private com.limelight.piulink.KeyboardCustomization keySettings;
    private final com.limelight.piulink.HeldRemoteKeys keyOwners = new com.limelight.piulink.HeldRemoteKeys();
    private static final int BOTTOM_KEYS = Integer.MIN_VALUE, RAIL_KEYS = Integer.MIN_VALUE + 1;
    private VirtualController virtualController;

    private PreferenceConfiguration prefConfig;
    private SharedPreferences tombstonePrefs;

    private NvConnection conn;
    private SpinnerDialog spinner;
    private boolean displayedFailureDialog = false;
    private boolean connecting = false;
    private boolean connected = false;
    private long connectionStartedAt;
    private boolean firstVideoFrameRendered;
    private long stageStartedAt;
    private boolean autoEnterPip = false;
    private boolean streamPageStopped;
    private boolean backgroundTransitionRequested;
    private String backgroundSession;
    private boolean activityResumed;
    private final com.limelight.binding.input.MouseInputStats mouseInputStats =
            new com.limelight.binding.input.MouseInputStats();
    private final com.limelight.binding.input.MouseInputStats touchInputStats =
            new com.limelight.binding.input.MouseInputStats();
    private boolean surfaceCreated = false;
    private boolean attemptedConnection = false;
    private int suppressPipRefCount = 0;
    private String pcName;
    private String appName;
    private NvApp app;
    private float desiredRefreshRate;

    private InputCaptureProvider inputCaptureProvider;
    private final com.limelight.binding.input.RelativeMouseMotion relativeMouseMotion =
            new com.limelight.binding.input.RelativeMouseMotion();
    private int modifierFlags = 0;
    private boolean grabbedInput = true;
    private boolean cursorVisible = false;
    private boolean touchCursorAck, touchCursorActive, touchPointerKnown;
    private float touchPointerX = .5f, touchPointerY = .5f;
    private android.widget.ImageView touchCursor;
    private final Handler cursorHandler = new Handler(Looper.getMainLooper());
    private int cursorUpdateGeneration;
    private boolean waitingForAllModifiersUp = false;
    private int specialKeyCode = KeyEvent.KEYCODE_UNKNOWN;
    private StreamView streamView;
    private long lastAbsTouchUpTime = 0;
    private long lastAbsTouchDownTime = 0;
    private float lastAbsTouchUpX, lastAbsTouchUpY;
    private float lastAbsTouchDownX, lastAbsTouchDownY;
    private final StreamViewport viewport = new StreamViewport();
    private long lastLocalViewportMotion;
    private float captureFractionX = 1f, captureFractionY = 1f;
    private int lastCaptureWidth, lastCaptureHeight;
    private long panFrameTime;
    private float panResponseMs;
    private final Runnable panFrame = new Runnable() {
        @Override public void run() {
            if (panFrameTime == 0 || streamView == null) return;
            long now = System.nanoTime();
            float elapsedMs = (now - panFrameTime) / 1_000_000f;
            float x = StreamViewport.approach(streamView.getTranslationX(), viewport.x, elapsedMs, panResponseMs);
            float y = StreamViewport.approach(streamView.getTranslationY(), viewport.y, elapsedMs, panResponseMs);
            streamView.setTranslationX(x);
            streamView.setTranslationY(y);
            drawTouchPointer();
            if (x == viewport.x && y == viewport.y) panFrameTime = 0;
            else {
                panFrameTime = now;
                streamView.postOnAnimation(this);
            }
        }
    };
    private boolean pinching, pendingPinch;
    private float pinchSpan, pinchMidX, pinchMidY;
    private boolean softwareKeyboardVisible;
    private com.limelight.piulink.SessionInputHints inputHints;
    private boolean hostUsingMicrophone, demandMuted, demandCapture;
    private Boolean hostMicrophoneSupported;
    private boolean microphoneStatusChecked;
    private long mousePressedAt;
    private float mousePressedX, mousePressedY;
    private static final int REQUEST_REMOTE_MIC = 48013;
    private X509Certificate serverCert;
    private RemoteMicrophone remoteMic;
    private TextView micButton, micBadge, micDetail;
    private String micDevice, micMessage;
    private boolean micPermissionPending, micPermissionGranted;
    private View keyboardLayoutRoot;
    private ViewTreeObserver.OnGlobalLayoutListener keyboardLayoutListener;

    private boolean isHidingOverlays;
    private TextView notificationOverlayView;
    private int requestedNotificationOverlayVisibility = View.GONE;
    private int lastConnectionStatus = MoonBridge.CONN_STATUS_OKAY;
    private TextView touchModeMenuButton, touchpadSpeedMenuButton;
    private TextView performanceOverlayView;
    private ScrollView shortcutRail;
    private GridLayout shortcutRailItems;
    private View shortcutRailHandle;
    private View shortcutRailTrigger;
    private View streamMenuHandle;
    private View streamOverlayScrim;
    private LinearLayout streamMenuPanel;
    private enum StreamMenuTab {
        SCREEN(R.string.stream_tab_screen, R.id.streamMenuScreenPage),
        INPUT(R.string.stream_tab_input, R.id.streamMenuInputPage),
        CONNECTION(R.string.stream_tab_connection, R.id.streamMenuConnectionPage),
        SESSION(R.string.stream_tab_session, R.id.streamMenuSessionPage);

        final int label;
        final int page;

        StreamMenuTab(int label, int page) {
            this.label = label;
            this.page = page;
        }
    }

    private final TextView[] streamTabButtons = new TextView[StreamMenuTab.values().length];
    private StreamMenuTab selectedStreamTab = StreamMenuTab.SCREEN;
    private ScrollView streamMenuScroll;
    private View streamMenuClose;
    private View streamMenuExit;
    private LinearLayout streamDisplayContent;
    private MonitorSelection.StreamDisplayAttachment streamDisplayAttachment;
    private TextView localCursorMenuButton;
    private TextView performanceMenuButton;
    private TextView pipMenuButton;
    private TextView backgroundDurationMenuButton;
    private boolean streamMenuOpen;
    private boolean consumeOverlayGesture;
    private boolean shortcutRailOpen;
    private long suppressOverlayFallbackUntilMs;
    private boolean television;
    private final TvStreamKeys tvKeys = new TvStreamKeys();
    private AlertDialog tvReconnectDialog;
    private int overlayHatDirection;
    private int overlayHatYDirection;
    private String activeShortcutRailAction;
    private int activeShortcutRailKeyCode = KeyEvent.KEYCODE_UNKNOWN;
    private byte activeShortcutRailModifiers;

    private MediaCodecDecoderRenderer decoderRenderer;
    private boolean reportedCrash;

    private final Handler autoBitrateHandler = new Handler(Looper.getMainLooper());
    private final Handler reconnectHandler = new Handler(Looper.getMainLooper());
    private DirectInviteTunnel.Recovery inviteRecovery;
    private Thread inviteRecoveryWorker;
    private static final String EXTRA_P2P_RECONNECT_ATTEMPT = "PiuLinkP2pReconnectAttempt";
    private static final long P2P_RECONNECT_DELAY_MS = 1200;
    private static final long P2P_RECONNECT_RESET_MS = 30_000;
    private static final long CONTENT_ADAPTIVE_RETRY_MS = 750;
    private static final int CONTENT_ADAPTIVE_MAX_ATTEMPTS = 8;
    private AutoBitrateManager.Session autoBitrateSession;
    private String inviteRouteStatus = "";
    private int connectionRouteLabel = R.string.route_address;
    private int lastRequestedNetworkBitrate;
    private int manualStreamBitrateKbps;
    private boolean streamBitrateChangePending;
    private TextView streamBitrateButton;
    private final Runnable restoreInviteBitrate = this::restoreNetworkTargetAfterModeChange;

    private void restoreNetworkTargetAfterModeChange() {
        if (connected && !streamPageStopped && conn != null && lastRequestedNetworkBitrate > 0 &&
                !streamBitrateChangePending && manualStreamBitrateKbps == 0 && conn.setLiveBitrate(lastRequestedNetworkBitrate))
            LimeLog.info("Restored P2P network bitrate after mode change: " + lastRequestedNetworkBitrate + " Kbps");
    }

    private void scheduleInviteBitrateRestore() {
        if (autoBitrateSession == null || !autoBitrateSession.isVpnInvite() || lastRequestedNetworkBitrate <= 0) return;
        // A resolution change can arrive through both Host confirmation and first rendered frame.
        autoBitrateHandler.removeCallbacks(restoreInviteBitrate);
        autoBitrateHandler.postDelayed(restoreInviteBitrate, 250);
    }
    private long streamConnectedAtMs;
    private boolean videoStallReported;
    private final VideoReceiveWindow videoReceiveWindow = new VideoReceiveWindow();
    private final long[] videoFrameCounts = new long[2];
    private int contentAdaptiveAttempts;
    private boolean contentAdaptiveControlTimedOut;
    private final Runnable contentAdaptiveControlRetry = new Runnable() {
        @Override
        public void run() {
            NvConnection connection = conn;
            if (!connected || connection == null || !connection.supportsPiuLinkControl()) {
                return;
            }

            int state = connection.getContentAdaptiveState();
            if (state >= 0) {
                contentAdaptiveControlTimedOut = false;
                LimeLog.info("PiuLink content-adaptive host encoding confirmed: " + state);
                return;
            }

            if (contentAdaptiveAttempts >= CONTENT_ADAPTIVE_MAX_ATTEMPTS) {
                contentAdaptiveControlTimedOut = true;
                LimeLog.warning("PiuLink content-adaptive host encoding confirmation timed out");
                return;
            }

            contentAdaptiveAttempts++;
            if (connection.setContentAdaptiveEncoding(prefConfig.contentAdaptiveEncoding)) {
                LimeLog.info("PiuLink content-adaptive host encoding requested, attempt " +
                        contentAdaptiveAttempts + ", enabled=" +
                        prefConfig.contentAdaptiveEncoding);
            }
            else {
                LimeLog.warning("PiuLink content-adaptive request could not be sent, attempt " +
                        contentAdaptiveAttempts);
            }
            autoBitrateHandler.postDelayed(this, CONTENT_ADAPTIVE_RETRY_MS);
        }
    };
    private final Runnable autoBitrateStableSample = new Runnable() {
        @Override
        public void run() {
            if (connected && autoBitrateSession != null) {
                long nowMs = android.os.SystemClock.elapsedRealtime();
                long decodeAgeMs = decoderRenderer.getLastDecodeUnitAgeMs();
                long renderAgeMs = decoderRenderer.getLastRenderedFrameAgeMs();
                long connectedForMs = nowMs - streamConnectedAtMs;
                boolean receiveStalled = decodeAgeMs >= 5_000 ||
                        (decodeAgeMs < 0 && connectedForMs >= 5_000);
                boolean renderStalled = renderAgeMs >= 5_000 ||
                        (renderAgeMs < 0 && connectedForMs >= 5_000);
                if (MoonBridge.readVideoFrameProgress(videoFrameCounts)) {
                    int missing = videoReceiveWindow.sample(videoFrameCounts[0], videoFrameCounts[1]);
                    if (receiveStalled && missing > 0 && !streamPageStopped) {
                        applyBitrateFeedback(0, missing, missing, (int)(MoonBridge.getEstimatedRttInfo() >> 32), nowMs);
                    }
                }
                if ((receiveStalled || renderStalled) && !videoStallReported) {
                    videoStallReported = true;
                    LimeLog.errEvent("stream.android.video_stalled", "stream",
                            "video stopped after connection", null, null,
                            LimeLog.fields("receive_stalled", receiveStalled,
                                    "render_stalled", renderStalled,
                                    "decode_unit_age_ms", decodeAgeMs,
                                    "render_age_ms", renderAgeMs,
                                    "connected_for_ms", connectedForMs));
                } else if (!receiveStalled && !renderStalled && videoStallReported) {
                    videoStallReported = false;
                    LimeLog.infoEvent("stream.android.video_resumed", "stream",
                            "video resumed after stall", null, null);
                }
                autoBitrateHandler.postDelayed(this, 5_000);
            }
        }
    };

    private WifiManager.WifiLock highPerfWifiLock;
    private WifiManager.WifiLock lowLatencyWifiLock;

    private boolean connectedToUsbDriverService = false;
    private ServiceConnection usbDriverServiceConnection = new ServiceConnection() {
        @Override
        public void onServiceConnected(ComponentName componentName, IBinder iBinder) {
            UsbDriverService.UsbDriverBinder binder = (UsbDriverService.UsbDriverBinder) iBinder;
            binder.setListener(controllerHandler);
            binder.setStateListener(Game.this);
            binder.start();
            connectedToUsbDriverService = true;
        }

        @Override
        public void onServiceDisconnected(ComponentName componentName) {
            connectedToUsbDriverService = false;
        }
    };

    public static final String EXTRA_HOST = "Host";
    public static final String EXTRA_PORT = "Port";
    public static final String EXTRA_HTTPS_PORT = "HttpsPort";
    public static final String EXTRA_APP_NAME = "AppName";
    public static final String EXTRA_APP_ID = "AppId";
    public static final String EXTRA_UNIQUEID = "UniqueId";
    public static final String EXTRA_PC_UUID = "UUID";
    public static final String EXTRA_PC_NAME = "PcName";
    public static final String EXTRA_APP_HDR = "HDR";
    public static final String EXTRA_SERVER_CERT = "ServerCert";
    public static final String EXTRA_STREAM_WIDTH = "PiuLinkStreamWidth";
    public static final String EXTRA_STREAM_HEIGHT = "PiuLinkStreamHeight";
    public static final String EXTRA_CONFIRMED_SWITCH_FROM = "PiuLinkConfirmedSwitchFrom";
    public static final String EXTRA_SUPER_SCREEN = "PiuLinkSuperScreen";
    public static final String EXTRA_DISPLAY_PREPARATION = "PiuLinkDisplayPreparation";
    private Intent replacementStreamIntent;
    public static final String EXTRA_STREAM_FPS = "PiuLinkStreamFps";

    public static volatile Game activeInstance = null;

    /** Reopen this device's existing stream window from its app library or shortcut. */
    public static boolean resumeActiveStream(Activity parent, String computerId, int appId, boolean superScreen) {
        Game game = activeInstance;
        if (game == null || !game.connected || game.leavingStream || game.isFinishing() || game.isDestroyed()) {
            return false;
        }
        Intent current = game.getIntent();
        if (superScreen != current.getBooleanExtra(EXTRA_SUPER_SCREEN, false)) return false;
        if (computerId == null || !computerId.equals(current.getStringExtra(EXTRA_PC_UUID))
                || appId != current.getIntExtra(EXTRA_APP_ID, StreamConfiguration.INVALID_APP_ID)) {
            return false;
        }
        parent.startActivity(new Intent(current).addFlags(
                Intent.FLAG_ACTIVITY_REORDER_TO_FRONT | Intent.FLAG_ACTIVITY_SINGLE_TOP));
        return true;
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        keySettings = new com.limelight.piulink.KeyboardCustomization(android.preference.PreferenceManager.getDefaultSharedPreferences(this));
        television = UiHelper.isTelevision(this);

        UiHelper.setLocale(this);

        // We don't want a title bar
        requestWindowFeature(Window.FEATURE_NO_TITLE);

        // Full-screen
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_FULLSCREEN);

        // If we're going to use immersive mode, we want to have
        // the entire screen
        getWindow().getDecorView().setSystemUiVisibility(
                View.SYSTEM_UI_FLAG_LAYOUT_STABLE |
                        View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION |
                        View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN);

        getWindow().addFlags(WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN);

        // Listen for UI visibility events
        getWindow().getDecorView().setOnSystemUiVisibilityChangeListener(this);

        // Change volume button behavior
        setVolumeControlStream(AudioManager.STREAM_MUSIC);

        // Inflate the content
        setContentView(R.layout.activity_game);

        // Start the spinner
        spinner = SpinnerDialog.displayConnection(this, R.string.conn_establishing_title,
                getResources().getString(R.string.conn_establishing_msg), true);

        // Read the stream preferences
        prefConfig = PreferenceConfiguration.readPreferences(this);
        int streamWidth = getIntent().getIntExtra(EXTRA_STREAM_WIDTH, 0);
        int streamHeight = getIntent().getIntExtra(EXTRA_STREAM_HEIGHT, 0);
        if (streamWidth > 0 && streamHeight > 0) {
            prefConfig.smartDisplay = false;
            prefConfig.width = streamWidth;
            prefConfig.height = streamHeight;
            LimeLog.info("Using selected stream resolution " +
                    streamWidth + "x" + streamHeight);
        }
        int streamFps = getIntent().getIntExtra(EXTRA_STREAM_FPS, 0);
        if (streamFps >= 30 && streamFps <= 360) {
            prefConfig.fps = streamFps;
            LimeLog.info("Using selected stream frame rate " + streamFps + " FPS");
        }
        tombstonePrefs = Game.this.getSharedPreferences("DecoderTombstone", 0);
        // Enter landscape unless we're on a square screen
        setPreferredOrientationForCurrentDisplay();

        if (prefConfig.stretchVideo || shouldIgnoreInsetsForResolution(prefConfig.width, prefConfig.height)) {
            // Allow the activity to layout under notches if the fill-screen option
            // was turned on by the user or it's a full-screen native resolution
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                getWindow().getAttributes().layoutInDisplayCutoutMode =
                        WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS;
            }
            else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                getWindow().getAttributes().layoutInDisplayCutoutMode =
                        WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES;
            }
        }

        // Listen for non-touch events on the game surface
        streamView = findViewById(R.id.surfaceView);
        touchCursor = findViewById(R.id.touchpadLocalCursor);
        layoutPrefs = android.preference.PreferenceManager.getDefaultSharedPreferences(this);
        applyCursorSize(StreamLayout.CURSOR_SIZE.read(layoutPrefs));
        streamView.addOnLayoutChangeListener((v,l,t,r,b,ol,ot,oright,ob) -> drawTouchPointer());
        streamView.setOnGenericMotionListener(this);
        streamView.setOnKeyListener(this);
        streamView.setInputCallbacks(this);
        // StreamView exposes an InputConnection for forwarding text to the host. Android TV
        // may interpret that as an invitation to open the IME as soon as the stream gains
        // focus, so keep implicit soft-input display disabled until the user asks for it.
        streamView.setTextInputEnabled(false);

        setupShortcutRail();
        setupStreamMenu();
        if (shortcutRailItems.getChildCount() > 0) {
            addStreamMenuButton(streamMenuPage(StreamMenuTab.INPUT), R.drawable.ic_shortcut_keys,
                    R.string.shortcut_rail_open, view -> shortcutRailTrigger.performClick());
        }
        getWindow().getDecorView().post(this::applyResponsiveStreamOverlayLayout);
        streamOverlayScrim = findViewById(R.id.streamOverlayScrim);
        streamOverlayScrim.setOnClickListener(view -> {
            releaseActiveShortcutRailChord();
            if (shortcutRailOpen) setShortcutRailOpen(false, true);
            if (streamMenuOpen) setStreamMenuOpen(false, true);
            streamView.requestFocus();
        });
        setupSoftwareKeyboardTracking();

        // Listen for touch events on the background touch view to enable trackpad mode
        // to work on areas outside of the StreamView itself. We use a separate View
        // for this rather than just handling it at the Activity level, because that
        // allows proper touch splitting, which the OSC relies upon.
        View backgroundTouchView = findViewById(R.id.backgroundTouchView);
        backgroundTouchView.setOnTouchListener(this);

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            // Request unbuffered input event dispatching for all input classes we handle here.
            // Without this, input events are buffered to be delivered in lock-step with VBlank,
            // artificially increasing input latency while streaming.
            streamView.requestUnbufferedDispatch(
                    InputDevice.SOURCE_CLASS_BUTTON | // Keyboards
                    InputDevice.SOURCE_CLASS_JOYSTICK | // Gamepads
                    InputDevice.SOURCE_CLASS_POINTER | // Touchscreens and mice (w/o pointer capture)
                    InputDevice.SOURCE_CLASS_POSITION | // Touchpads
                    InputDevice.SOURCE_CLASS_TRACKBALL // Mice (pointer capture)
            );
            backgroundTouchView.requestUnbufferedDispatch(
                    InputDevice.SOURCE_CLASS_BUTTON | // Keyboards
                    InputDevice.SOURCE_CLASS_JOYSTICK | // Gamepads
                    InputDevice.SOURCE_CLASS_POINTER | // Touchscreens and mice (w/o pointer capture)
                    InputDevice.SOURCE_CLASS_POSITION | // Touchpads
                    InputDevice.SOURCE_CLASS_TRACKBALL // Mice (pointer capture)
            );
        }

        notificationOverlayView = findViewById(R.id.notificationOverlay);

        performanceOverlayView = findViewById(R.id.performanceOverlay);

        inputCaptureProvider = InputCaptureManager.getInputCaptureProvider(this, this);

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            streamView.setOnCapturedPointerListener(new View.OnCapturedPointerListener() {
                @Override
                public boolean onCapturedPointer(View view, MotionEvent motionEvent) {
                    return handleMotionEvent(view, motionEvent);
                }
            });
        }

        // Warn the user if they're on a metered connection
        ConnectivityManager connMgr = (ConnectivityManager) getSystemService(Context.CONNECTIVITY_SERVICE);
        if (connMgr.isActiveNetworkMetered()) {
            displayTransientMessage(getResources().getString(R.string.conn_metered));
        }

        // Make sure Wi-Fi is fully powered up
        WifiManager wifiMgr = (WifiManager) getApplicationContext().getSystemService(Context.WIFI_SERVICE);
        try {
            highPerfWifiLock = wifiMgr.createWifiLock(WifiManager.WIFI_MODE_FULL_HIGH_PERF, "Moonlight High Perf Lock");
            highPerfWifiLock.setReferenceCounted(false);
            highPerfWifiLock.acquire();

            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                lowLatencyWifiLock = wifiMgr.createWifiLock(WifiManager.WIFI_MODE_FULL_LOW_LATENCY, "Moonlight Low Latency Lock");
                lowLatencyWifiLock.setReferenceCounted(false);
                lowLatencyWifiLock.acquire();
            }
        } catch (SecurityException e) {
            // Some Samsung Galaxy S10+/S10e devices throw a SecurityException from
            // WifiLock.acquire() even though we have android.permission.WAKE_LOCK in our manifest.
            e.printStackTrace();
        }

        appName = Game.this.getIntent().getStringExtra(EXTRA_APP_NAME);
        pcName = Game.this.getIntent().getStringExtra(EXTRA_PC_NAME);

        String host = Game.this.getIntent().getStringExtra(EXTRA_HOST);
        connectionRouteLabel = com.limelight.computers.DirectInviteTunnel.isEndpoint(host)
                ? R.string.route_invitation
                : NetHelper.isPrivateHostAddress(host) ? R.string.route_lan : R.string.route_address;
        spinner.setMessage(getString(R.string.connection_progress_detail,
                getString(connectionRouteLabel), getString(R.string.conn_establishing_msg)));
        if (com.limelight.computers.DirectInviteTunnel.isEndpoint(host) && NetHelper.isActiveNetworkVpn(this)) {
            inviteRouteStatus = "\n" + getString(com.limelight.computers.DirectInviteTunnel.routeLabel(host));
        }
        prefConfig.preferAv1ForAuto = AutoCodecPolicy.preferAv1(host, prefConfig.width, prefConfig.height,
                connMgr.isActiveNetworkMetered());
        LimeLog.info("PiuLink automatic codec mode: " +
                (prefConfig.preferAv1ForAuto ? "efficiency (AV1 when hardware-capable)" : "balanced (HEVC/H.264)"));
        int port = Game.this.getIntent().getIntExtra(EXTRA_PORT, NvHTTP.DEFAULT_HTTP_PORT);
        int httpsPort = Game.this.getIntent().getIntExtra(EXTRA_HTTPS_PORT, 0); // 0 is treated as unknown
        int appId = Game.this.getIntent().getIntExtra(EXTRA_APP_ID, StreamConfiguration.INVALID_APP_ID);
        String uniqueId = Game.this.getIntent().getStringExtra(EXTRA_UNIQUEID);
        String pcUuid = Game.this.getIntent().getStringExtra(EXTRA_PC_UUID);
        inviteRecovery = DirectInviteTunnel.captureRecovery(host, pcUuid);
        boolean appSupportsHdr = Game.this.getIntent().getBooleanExtra(EXTRA_APP_HDR, false);
        byte[] derCertData = Game.this.getIntent().getByteArrayExtra(EXTRA_SERVER_CERT);

        app = new NvApp(appName != null ? appName : "app", appId, appSupportsHdr);
        if (app.hasDesktopName() && prefConfig.touchscreenTrackpad && com.limelight.computers.DirectInviteTunnel.isEndpoint(host) &&
                !android.preference.PreferenceManager.getDefaultSharedPreferences(this).contains("checkbox_local_cursor"))
            prefConfig.localCursor = true;

        try {
            if (derCertData != null) {
                serverCert = (X509Certificate) CertificateFactory.getInstance("X.509")
                        .generateCertificate(new ByteArrayInputStream(derCertData));
            }
        } catch (CertificateException e) {
            e.printStackTrace();
        }

        if (appId == StreamConfiguration.INVALID_APP_ID) {
            finish();
            return;
        }

        if (prefConfig.autoBitrate) {
            autoBitrateSession = new AutoBitrateManager(this).beginSession(
                    host, prefConfig.saveDataOnMeteredNetwork,
                    prefConfig.width, prefConfig.height, prefConfig.fps, prefConfig.autoBitrateMode);
            LimeLog.info("Auto bitrate initial target " + autoBitrateSession.getSelectedKbps() +
                    " Kbps, bandwidth budget=" + autoBitrateSession.getCeilingKbps() + " Kbps" +
                    " route=" + autoBitrateSession.getRoute() +
                    " vpnInvite=" + autoBitrateSession.isVpnInvite() +
                    " downstreamEstimate=" + autoBitrateSession.getDownstreamEstimateKbps() + " Kbps");
            prefConfig.bitrate = autoBitrateSession.getSelectedKbps();
        }

        // Initialize the MediaCodec helper before creating the decoder
        GlPreferences glPrefs = GlPreferences.readPreferences(this);
        MediaCodecHelper.initialize(this, glPrefs.glRenderer);

        // Check if the user has enabled HDR
        boolean willStreamHdr = false;
        if (prefConfig.enableHdr) {
            // Start our HDR checklist
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N) {
                Display display = getWindowManager().getDefaultDisplay();
                Display.HdrCapabilities hdrCaps = display.getHdrCapabilities();

                // We must now ensure our display is compatible with HDR10
                if (hdrCaps != null) {
                    // getHdrCapabilities() returns null on Lenovo Lenovo Mirage Solo (vega), Android 8.0
                    for (int hdrType : hdrCaps.getSupportedHdrTypes()) {
                        if (hdrType == Display.HdrCapabilities.HDR_TYPE_HDR10) {
                            willStreamHdr = true;
                            break;
                        }
                    }
                }

                if (!willStreamHdr) {
                    // Nope, no HDR for us :(
                    Toast.makeText(this, "Display does not support HDR10", Toast.LENGTH_LONG).show();
                }
            }
            else {
                Toast.makeText(this, "HDR requires Android 7.0 or later", Toast.LENGTH_LONG).show();
            }
        }

        // Check if the user has enabled performance stats overlay
        if (prefConfig.enablePerfOverlay) {
            performanceOverlayView.setVisibility(View.VISIBLE);
        }

        decoderRenderer = new MediaCodecDecoderRenderer(
                this,
                prefConfig,
                new CrashListener() {
                    @Override
                    public void notifyCrash(Exception e) {
                        // The MediaCodec instance is going down due to a crash
                        // let's tell the user something when they open the app again

                        // We must use commit because the app will crash when we return from this function
                        tombstonePrefs.edit().putInt("CrashCount", tombstonePrefs.getInt("CrashCount", 0) + 1).commit();
                        reportedCrash = true;
                    }
                },
                tombstonePrefs.getInt("CrashCount", 0),
                connMgr.isActiveNetworkMetered(),
                willStreamHdr,
                glPrefs.glRenderer,
                this);

        // Don't stream HDR if the decoder can't support it
        if (willStreamHdr && !decoderRenderer.isHevcMain10Hdr10Supported() && !decoderRenderer.isAv1Main10Supported()) {
            willStreamHdr = false;
            Toast.makeText(this, "Decoder does not support HDR10 profile", Toast.LENGTH_LONG).show();
        }

        // Display a message to the user if HEVC was forced on but we still didn't find a decoder
        if (prefConfig.videoFormat == PreferenceConfiguration.FormatOption.FORCE_HEVC && !decoderRenderer.isHevcSupported()) {
            Toast.makeText(this, "No HEVC decoder found", Toast.LENGTH_LONG).show();
        }

        // Display a message to the user if AV1 was forced on but we still didn't find a decoder
        if (prefConfig.videoFormat == PreferenceConfiguration.FormatOption.FORCE_AV1 && !decoderRenderer.isAv1Supported()) {
            Toast.makeText(this, "No AV1 decoder found", Toast.LENGTH_LONG).show();
        }

        // H.264 is always supported
        int supportedVideoFormats = MoonBridge.VIDEO_FORMAT_H264;
        if (decoderRenderer.isHevcSupported()) {
            supportedVideoFormats |= MoonBridge.VIDEO_FORMAT_H265;
            if (willStreamHdr && decoderRenderer.isHevcMain10Hdr10Supported()) {
                supportedVideoFormats |= MoonBridge.VIDEO_FORMAT_H265_MAIN10;
            }
        }
        if (decoderRenderer.isAv1Supported()) {
            supportedVideoFormats |= MoonBridge.VIDEO_FORMAT_AV1_MAIN8;
            if (willStreamHdr && decoderRenderer.isAv1Main10Supported()) {
                supportedVideoFormats |= MoonBridge.VIDEO_FORMAT_AV1_MAIN10;
            }
        }

        int gamepadMask = ControllerHandler.getAttachedControllerMask(this);
        if (!prefConfig.multiController) {
            // Always set gamepad 1 present for when multi-controller is
            // disabled for games that don't properly support detection
            // of gamepads removed and replugged at runtime.
            gamepadMask = 1;
        }
        if (prefConfig.onscreenController) {
            // If we're using OSC, always set at least gamepad 1.
            gamepadMask |= 1;
        }

        // Set to the optimal mode for streaming
        float displayRefreshRate = prepareDisplayForRendering();
        LimeLog.info("Display refresh rate: "+displayRefreshRate);

        // If the user requested frame pacing using a capped FPS, we will need to change our
        // desired FPS setting here in accordance with the active display refresh rate.
        int roundedRefreshRate = Math.round(displayRefreshRate);
        int chosenFrameRate = prefConfig.fps;
        if (prefConfig.framePacing == PreferenceConfiguration.FRAME_PACING_CAP_FPS) {
            if (prefConfig.fps >= roundedRefreshRate) {
                if (prefConfig.fps > roundedRefreshRate + 3) {
                    // Use frame drops when rendering above the screen frame rate
                    prefConfig.framePacing = PreferenceConfiguration.FRAME_PACING_BALANCED;
                    LimeLog.info("Using drop mode for FPS > Hz");
                } else if (roundedRefreshRate <= 49) {
                    // Let's avoid clearly bogus refresh rates and fall back to legacy rendering
                    prefConfig.framePacing = PreferenceConfiguration.FRAME_PACING_BALANCED;
                    LimeLog.info("Bogus refresh rate: " + roundedRefreshRate);
                }
                else {
                    chosenFrameRate = roundedRefreshRate - 1;
                    LimeLog.info("Adjusting FPS target for screen to " + chosenFrameRate);
                }
            }
        }

        int confirmedSwitchFrom = savedInstanceState == null ? getIntent().getIntExtra(EXTRA_CONFIRMED_SWITCH_FROM, 0) : 0;
        getIntent().removeExtra(EXTRA_CONFIRMED_SWITCH_FROM);
        StreamConfiguration config = new StreamConfiguration.Builder()
                .setConfirmedSwitchFrom(confirmedSwitchFrom)
                .setResolution(prefConfig.width, prefConfig.height)
                .setDisplayPreparationId(getIntent().getStringExtra(EXTRA_DISPLAY_PREPARATION))
                .setLaunchRefreshRate(prefConfig.fps)
                .setRefreshRate(chosenFrameRate)
                .setApp(app)
                .setBitrate(prefConfig.bitrate)
                .setEnableSops(prefConfig.smartDisplay || prefConfig.enableSops)
                .enableAdaptiveResolution(prefConfig.smartDisplay)
                .enableLocalAudioPlayback(prefConfig.playHostAudio)
                .setMaxPacketSize(com.limelight.computers.DirectInviteTunnel.isEndpoint(host) ? 1024 : 1392)
                .setRemoteConfiguration(com.limelight.computers.DirectInviteTunnel.isEndpoint(host) ?
                        StreamConfiguration.STREAM_CFG_REMOTE : StreamConfiguration.STREAM_CFG_AUTO)
                .setSupportedVideoFormats(supportedVideoFormats)
                .setHostGamepadMode(prefConfig.hostGamepadMode)
                .setAttachedGamepadMask(gamepadMask)
                .setClientRefreshRateX100((int)(displayRefreshRate * 100))
                .setAudioConfiguration(prefConfig.audioConfiguration)
                .setColorSpace(decoderRenderer.getPreferredColorSpace())
                .setColorRange(decoderRenderer.getPreferredColorRange())
                .setPersistGamepadsAfterDisconnect(!prefConfig.multiController)
                .build();

        // Initialize the connection
        conn = new NvConnection(getApplicationContext(),
                new ComputerDetails.AddressTuple(host, port),
                httpsPort, uniqueId, config,
                PlatformBinding.getCryptoProvider(this), serverCert, pcUuid);
        conn.prelaunchApp(this);
        controllerHandler = new ControllerHandler(this, conn, this, prefConfig);
        keyboardTranslator = new KeyboardTranslator();

        InputManager inputManager = (InputManager) getSystemService(Context.INPUT_SERVICE);
        inputManager.registerInputDeviceListener(keyboardTranslator, null);

        String sessionId = getIntent().getStringExtra(EXTRA_DISPLAY_PREPARATION);
        if (sessionId != null && serverCert != null) {
            inputHints = new com.limelight.piulink.SessionInputHints(this, host, sessionId, pcUuid, serverCert, prefConfig.requestedMicrophoneBackend,
                    new com.limelight.piulink.SessionInputHints.Listener() {
                        public boolean canShowKeyboard() { return UiHelper.isTouchscreenClient(Game.this) && canAutoShowKeyboard(); }
                        public void showKeyboard() { openSoftwareKeyboard(true); }
                        public void viewportPosition(float x, float y, boolean caret, long requestedAt) {
                            if (!caret && touchCursorAck && !touchPointerKnown && Float.isFinite(x) && Float.isFinite(y)) {
                                touchPointerX = .5f + (x - .5f) * captureFractionX;
                                touchPointerY = .5f + (y - .5f) * captureFractionY;
                                touchPointerKnown = true;
                                drawTouchPointer();
                                updatePointerTracking();
                            }
                            if (pinching) return;
                            if (!caret && requestedAt <= lastLocalViewportMotion) return;
                            viewport.position(0.5f + (x - 0.5f) * captureFractionX,
                                    0.5f + (y - 0.5f) * captureFractionY, caret);
                            if (caret) applyViewport();
                            else animatePointerPan(false);
                        }
                        public void microphoneUse(boolean active, Boolean supported, boolean checked) {
                            boolean capabilityChanged = (checked && !microphoneStatusChecked) ||
                                    (supported != null && !supported.equals(hostMicrophoneSupported));
                            if (checked) microphoneStatusChecked = true;
                            if (supported != null) hostMicrophoneSupported = supported;
                            if (!hostMicAvailable()) {
                                hostUsingMicrophone = false;
                                if (micPermissionPending || remoteMic != null) stopRemoteMicrophone();
                                updateMicControls();
                                return;
                            }
                            boolean changed = hostUsingMicrophone != active;
                            hostUsingMicrophone = active;
                            if (changed && active && canSendRemoteText()) {
                                Toast.makeText(Game.this, R.string.host_mic_in_use, Toast.LENGTH_LONG).show();
                            }
                            if (!active) {
                                demandMuted = false;
                                if (demandCapture) stopRemoteMicrophone();
                            } else if (autoMicEnabled(Game.this, getIntent().getStringExtra(EXTRA_PC_UUID)) && !demandMuted && remoteMic == null && !micPermissionPending &&
                                    canSendRemoteText() && checkCallingOrSelfPermission(android.Manifest.permission.RECORD_AUDIO)
                                    == PackageManager.PERMISSION_GRANTED) {
                                demandCapture = true;
                                toggleRemoteMicrophone();
                            }
                            if (changed || capabilityChanged) updateMicControls();
                        }
                    });
        }
        initializeTouchContexts();

        if (prefConfig.onscreenController) {
            // create virtual onscreen controller
            virtualController = new VirtualController(controllerHandler,
                    (FrameLayout)streamView.getParent(),
                    this);
            virtualController.refreshLayout();
            virtualController.show();
        }

        if (prefConfig.usbDriver) {
            // Start the USB driver
            bindService(new Intent(this, UsbDriverService.class),
                    usbDriverServiceConnection, Service.BIND_AUTO_CREATE);
        }

        if (!decoderRenderer.isAvcSupported()) {
            if (spinner != null) {
                spinner.dismiss();
                spinner = null;
            }

            // If we can't find an AVC decoder, we can't proceed
            Dialog.displayDialog(this, R.string.conn_error_title,
                    "This device or ROM doesn't support hardware accelerated H.264 playback.", true);
            return;
        }

        // The connection will be started when the surface gets created
        streamView.getHolder().addCallback(this);
    }

    private void setPreferredOrientationForCurrentDisplay() {
        Display display = getWindowManager().getDefaultDisplay();

        // For semi-square displays, we use more complex logic to determine which orientation to use (if any)
        if (PreferenceConfiguration.isSquarishScreen(display)) {
            int desiredOrientation = Configuration.ORIENTATION_UNDEFINED;

            // OSC doesn't properly support portrait displays, so don't use it in portrait mode by default
            if (prefConfig.onscreenController) {
                desiredOrientation = Configuration.ORIENTATION_LANDSCAPE;
            }

            // For native resolution, we will lock the orientation to the one that matches the specified resolution
            if (PreferenceConfiguration.isNativeResolution(prefConfig.width, prefConfig.height)) {
                if (prefConfig.width > prefConfig.height) {
                    desiredOrientation = Configuration.ORIENTATION_LANDSCAPE;
                }
                else {
                    desiredOrientation = Configuration.ORIENTATION_PORTRAIT;
                }
            }

            if (desiredOrientation == Configuration.ORIENTATION_LANDSCAPE) {
                setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_USER_LANDSCAPE);
            }
            else if (desiredOrientation == Configuration.ORIENTATION_PORTRAIT) {
                setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_USER_PORTRAIT);
            }
            else {
                // If we don't have a reason to lock to portrait or landscape, allow any orientation
                setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_FULL_USER);
            }
        }
        else {
            // For regular displays, we always request landscape
            setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_USER_LANDSCAPE);
        }
    }

    @Override
    public void onConfigurationChanged(Configuration newConfig) {
        super.onConfigurationChanged(newConfig);

        // Set requested orientation for possible new screen size
        setPreferredOrientationForCurrentDisplay();

        if (virtualController != null) {
            // Refresh layout of OSC for possible new screen size
            virtualController.refreshLayout();
        }

        // Hide on-screen overlays in PiP mode
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            if (inPictureInPicture()) {
                isHidingOverlays = true;
                hidePcKeyboard();
                updateBottomShortcuts();

                if (virtualController != null) {
                    virtualController.hide();
                }

                performanceOverlayView.setVisibility(View.GONE);
                notificationOverlayView.setVisibility(View.GONE);
                if (shortcutRail != null) {
                    shortcutRail.animate().cancel();
                    shortcutRail.setVisibility(View.GONE);
                }
                if (shortcutRailHandle != null) {
                    shortcutRailHandle.setVisibility(View.GONE);
                }
                if (streamMenuHandle != null) streamMenuHandle.setVisibility(View.GONE);
                if (streamMenuPanel != null) streamMenuPanel.setVisibility(View.GONE);
                detachStreamDisplayControls();

                // A display/orientation callback can arrive while onCreate() is still building
                // the streaming input stack. There are no sensors to suspend until that is done.
                if (controllerHandler != null) {
                    controllerHandler.disableSensors();
                }

                // Update GameManager state to indicate we're in PiP (still gaming, but interruptible)
                UiHelper.notifyStreamEnteringPiP(this);
            }
            else {
                isHidingOverlays = false;
                updateBottomShortcuts();

                // Restore overlays to previous state when leaving PiP

                if (virtualController != null) {
                    virtualController.show();
                }

                if (prefConfig.enablePerfOverlay) {
                    performanceOverlayView.setVisibility(View.VISIBLE);
                }

                notificationOverlayView.setVisibility(requestedNotificationOverlayVisibility);
                restoreShortcutRailVisibility();
                if (streamMenuHandle != null)
                    streamMenuHandle.setVisibility(streamMenuOpen ? View.GONE : View.VISIBLE);
                if (streamMenuPanel != null && streamMenuOpen) {
                    streamMenuPanel.setVisibility(View.VISIBLE);
                    attachStreamDisplayControls();
                }

                // See the matching PiP-entry guard above: configuration changes are allowed
                // before ControllerHandler is initialized.
                if (controllerHandler != null) {
                    controllerHandler.enableSensors();
                }

                // Update GameManager state to indicate we're out of PiP (gaming, non-interruptible)
                UiHelper.notifyStreamExitingPiP(this);
            }
        }

    }

    @TargetApi(Build.VERSION_CODES.O)
    private PictureInPictureParams getPictureInPictureParams(boolean autoEnter) {
        PictureInPictureParams.Builder builder =
                new PictureInPictureParams.Builder()
                        .setAspectRatio(pictureInPictureAspectRatio())
                        .setSourceRectHint(new Rect(
                                streamView.getLeft(), streamView.getTop(),
                                streamView.getRight(), streamView.getBottom()));

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            builder.setAutoEnterEnabled(autoEnter);
            builder.setSeamlessResizeEnabled(true);
        }

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            if (appName != null) {
                builder.setTitle(appName);
                if (pcName != null) {
                    builder.setSubtitle(pcName);
                }
            }
            else if (pcName != null) {
                builder.setTitle(pcName);
            }
        }

        return builder.build();
    }

    private Rational pictureInPictureAspectRatio() {
        int width = Math.max(1, prefConfig.width), height = Math.max(1, prefConfig.height);
        if ((long)width * 100 > (long)height * 239) return new Rational(239, 100);
        if ((long)height * 100 > (long)width * 239) return new Rational(100, 239);
        return new Rational(width, height);
    }

    private void updatePipAutoEnter() {
        if (!getPackageManager().hasSystemFeature(PackageManager.FEATURE_PICTURE_IN_PICTURE)) {
            autoEnterPip = false;
            return;
        }

        // Keep the established transport alive while the user briefly switches apps. Explicit
        // Back navigation still ends the Sunshine session in onBackPressed().
        boolean autoEnter = prefConfig.enablePip && connected && !leavingStream && !micPermissionPending && suppressPipRefCount == 0;

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            setPictureInPictureParams(getPictureInPictureParams(autoEnter));
        }
        else {
            autoEnterPip = autoEnter;
        }
    }

    public void setMetaKeyCaptureState(boolean enabled) {
        // This uses custom APIs present on some Samsung devices to allow capture of
        // meta key events while streaming.
        try {
            Class<?> semWindowManager = Class.forName("com.samsung.android.view.SemWindowManager");
            Method getInstanceMethod = semWindowManager.getMethod("getInstance");
            Object manager = getInstanceMethod.invoke(null);

            if (manager != null) {
                Class<?>[] parameterTypes = new Class<?>[2];
                parameterTypes[0] = ComponentName.class;
                parameterTypes[1] = boolean.class;
                Method requestMetaKeyEventMethod = semWindowManager.getDeclaredMethod("requestMetaKeyEvent", parameterTypes);
                requestMetaKeyEventMethod.invoke(manager, this.getComponentName(), enabled);
            }
            else {
                LimeLog.warning("SemWindowManager.getInstance() returned null");
            }
        } catch (ClassNotFoundException e) {
            e.printStackTrace();
        } catch (NoSuchMethodException e) {
            e.printStackTrace();
        } catch (InvocationTargetException e) {
            e.printStackTrace();
        } catch (IllegalAccessException e) {
            e.printStackTrace();
        }
    }

    @Override
    public void onUserLeaveHint() {
        super.onUserLeaveHint();

        if (prefConfig.enablePip && connected && !leavingStream && !micPermissionPending && suppressPipRefCount == 0 &&
                Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            try {
                backgroundTransitionRequested = enterPictureInPictureMode(
                        getPictureInPictureParams(false));
                if (backgroundTransitionRequested) {
                    startBackgroundStreamService();
                    return;
                }
            }
            catch (IllegalStateException | IllegalArgumentException exception) {
                LimeLog.warning("Unable to enter background PiP: " + exception.getMessage());
            }
        }

        // PiP is only supported on Oreo and later, and we don't need to manually enter PiP on
        // Android S and later. On Android R, we will use onPictureInPictureRequested() instead.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && Build.VERSION.SDK_INT < Build.VERSION_CODES.R) {
            if (autoEnterPip) {
                try {
                    // This has thrown all sorts of weird exceptions on Samsung devices
                    // running Oreo. Just eat them and close gracefully on leave, rather
                    // than crashing.
                    enterPictureInPictureMode(getPictureInPictureParams(false));
                } catch (Exception e) {
                    e.printStackTrace();
                }
            }
        }
    }

    @Override
    @TargetApi(Build.VERSION_CODES.R)
    public boolean onPictureInPictureRequested() {
        // Enter PiP when requested unless we're on Android 12 which supports auto-enter.
        if (autoEnterPip && Build.VERSION.SDK_INT < Build.VERSION_CODES.S) {
            enterPictureInPictureMode(getPictureInPictureParams(false));
        }
        return true;
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus) startGrantedMicrophone();

        // We can't guarantee the state of modifiers keys which may have
        // lifted while focus was not on us. Clear the modifier state.
        if (!hasFocus) {
            if (remoteMic != null) {
                stopRemoteMicrophone();
            }
            releaseForwardedKeys();
            if (inputHints != null) inputHints.cancelTap();
        }
        syncKeyboardOwner();

        // With Android native pointer capture, capture is lost when focus is lost,
        // so it must be requested again when focus is regained.
        inputCaptureProvider.onWindowFocusChanged(hasFocus);
        if (!hasFocus) {
            relativeMouseMotion.reset();
        }
    }

    private boolean isRefreshRateEqualMatch(float refreshRate) {
        return refreshRate >= prefConfig.fps &&
                refreshRate <= prefConfig.fps + 3;
    }

    private boolean isRefreshRateGoodMatch(float refreshRate) {
        return refreshRate >= prefConfig.fps &&
                Math.round(refreshRate) % prefConfig.fps <= 3;
    }

    private boolean shouldIgnoreInsetsForResolution(int width, int height) {
        // Never ignore insets for non-native resolutions
        if (!PreferenceConfiguration.isNativeResolution(width, height)) {
            return false;
        }

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
            Display display = getWindowManager().getDefaultDisplay();
            for (Display.Mode candidate : display.getSupportedModes()) {
                // Ignore insets if this is an exact match for the display resolution
                if ((width == candidate.getPhysicalWidth() && height == candidate.getPhysicalHeight()) ||
                        (height == candidate.getPhysicalWidth() && width == candidate.getPhysicalHeight())) {
                    return true;
                }
            }
        }

        return false;
    }

    private boolean mayReduceRefreshRate() {
        return prefConfig.framePacing == PreferenceConfiguration.FRAME_PACING_CAP_FPS ||
                prefConfig.framePacing == PreferenceConfiguration.FRAME_PACING_MAX_SMOOTHNESS ||
                (prefConfig.framePacing == PreferenceConfiguration.FRAME_PACING_BALANCED && prefConfig.reduceRefreshRate);
    }

    private float prepareDisplayForRendering() {
        Display display = getWindowManager().getDefaultDisplay();
        WindowManager.LayoutParams windowLayoutParams = getWindow().getAttributes();
        float displayRefreshRate;

        // On M, we can explicitly set the optimal display mode
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
            Display.Mode bestMode = display.getMode();
            boolean isNativeResolutionStream = PreferenceConfiguration.isNativeResolution(prefConfig.width, prefConfig.height);
            boolean refreshRateIsGood = isRefreshRateGoodMatch(bestMode.getRefreshRate());
            boolean refreshRateIsEqual = isRefreshRateEqualMatch(bestMode.getRefreshRate());

            LimeLog.info("Current display mode: "+bestMode.getPhysicalWidth()+"x"+
                    bestMode.getPhysicalHeight()+"x"+bestMode.getRefreshRate());

            for (Display.Mode candidate : display.getSupportedModes()) {
                boolean refreshRateReduced = candidate.getRefreshRate() < bestMode.getRefreshRate();
                boolean resolutionReduced = candidate.getPhysicalWidth() < bestMode.getPhysicalWidth() ||
                        candidate.getPhysicalHeight() < bestMode.getPhysicalHeight();
                boolean resolutionFitsStream = candidate.getPhysicalWidth() >= prefConfig.width &&
                        candidate.getPhysicalHeight() >= prefConfig.height;

                LimeLog.info("Examining display mode: "+candidate.getPhysicalWidth()+"x"+
                        candidate.getPhysicalHeight()+"x"+candidate.getRefreshRate());

                if (candidate.getPhysicalWidth() > 4096 && prefConfig.width <= 4096) {
                    // Avoid resolutions options above 4K to be safe
                    continue;
                }

                // On non-4K streams, we force the resolution to never change unless it's above
                // 60 FPS, which may require a resolution reduction due to HDMI bandwidth limitations,
                // or it's a native resolution stream.
                if (prefConfig.width < 3840 && prefConfig.fps <= 60 && !isNativeResolutionStream) {
                    if (display.getMode().getPhysicalWidth() != candidate.getPhysicalWidth() ||
                            display.getMode().getPhysicalHeight() != candidate.getPhysicalHeight()) {
                        continue;
                    }
                }

                // Make sure the resolution doesn't regress unless if it's over 60 FPS
                // where we may need to reduce resolution to achieve the desired refresh rate.
                if (resolutionReduced && !(prefConfig.fps > 60 && resolutionFitsStream)) {
                    continue;
                }

                if (mayReduceRefreshRate() && refreshRateIsEqual && !isRefreshRateEqualMatch(candidate.getRefreshRate())) {
                    // If we had an equal refresh rate and this one is not, skip it. In min latency
                    // mode, we want to always prefer the highest frame rate even though it may cause
                    // microstuttering.
                    continue;
                }
                else if (refreshRateIsGood) {
                    // We've already got a good match, so if this one isn't also good, it's not
                    // worth considering at all.
                    if (!isRefreshRateGoodMatch(candidate.getRefreshRate())) {
                        continue;
                    }

                    if (mayReduceRefreshRate()) {
                        // User asked for the lowest possible refresh rate, so don't raise it if we
                        // have a good match already
                        if (candidate.getRefreshRate() > bestMode.getRefreshRate()) {
                            continue;
                        }
                    }
                    else {
                        // User asked for the highest possible refresh rate, so don't reduce it if we
                        // have a good match already
                        if (refreshRateReduced) {
                            continue;
                        }
                    }
                }
                else if (!isRefreshRateGoodMatch(candidate.getRefreshRate())) {
                    // We didn't have a good match and this match isn't good either, so just don't
                    // reduce the refresh rate.
                    if (refreshRateReduced) {
                        continue;
                    }
                } else {
                    // We didn't have a good match and this match is good. Prefer this refresh rate
                    // even if it reduces the refresh rate. Lowering the refresh rate can be beneficial
                    // when streaming a 60 FPS stream on a 90 Hz device. We want to select 60 Hz to
                    // match the frame rate even if the active display mode is 90 Hz.
                }

                bestMode = candidate;
                refreshRateIsGood = isRefreshRateGoodMatch(candidate.getRefreshRate());
                refreshRateIsEqual = isRefreshRateEqualMatch(candidate.getRefreshRate());
            }

            LimeLog.info("Best display mode: "+bestMode.getPhysicalWidth()+"x"+
                    bestMode.getPhysicalHeight()+"x"+bestMode.getRefreshRate());

            // Only apply new window layout parameters if we've actually changed the display mode
            if (display.getMode().getModeId() != bestMode.getModeId()) {
                // If we only changed refresh rate and we're on an OS that supports Surface.setFrameRate()
                // use that instead of using preferredDisplayModeId to avoid the possibility of triggering
                // bugs that can cause the system to switch from 4K60 to 4K24 on Chromecast 4K.
                if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S ||
                        display.getMode().getPhysicalWidth() != bestMode.getPhysicalWidth() ||
                        display.getMode().getPhysicalHeight() != bestMode.getPhysicalHeight()) {
                    // Apply the display mode change
                    windowLayoutParams.preferredDisplayModeId = bestMode.getModeId();
                    getWindow().setAttributes(windowLayoutParams);
                }
                else {
                    LimeLog.info("Using setFrameRate() instead of preferredDisplayModeId due to matching resolution");
                }
            }
            else {
                LimeLog.info("Current display mode is already the best display mode");
            }

            displayRefreshRate = bestMode.getRefreshRate();
        }
        // On L, we can at least tell the OS that we want a refresh rate
        else {
            float bestRefreshRate = display.getRefreshRate();
            for (float candidate : display.getSupportedRefreshRates()) {
                LimeLog.info("Examining refresh rate: "+candidate);

                if (candidate > bestRefreshRate) {
                    // Ensure the frame rate stays around 60 Hz for <= 60 FPS streams
                    if (prefConfig.fps <= 60) {
                        if (candidate >= 63) {
                            continue;
                        }
                    }

                    bestRefreshRate = candidate;
                }
            }

            LimeLog.info("Selected refresh rate: "+bestRefreshRate);
            windowLayoutParams.preferredRefreshRate = bestRefreshRate;
            displayRefreshRate = bestRefreshRate;

            // Apply the refresh rate change
            getWindow().setAttributes(windowLayoutParams);
        }

        // Until Marshmallow, we can't ask for a 4K display mode, so we'll
        // need to hint the OS to provide one.
        boolean aspectRatioMatch = false;
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.M) {
            // We'll calculate whether we need to scale by aspect ratio. If not, we'll use
            // setFixedSize so we can handle 4K properly. The only known devices that have
            // >= 4K screens have exactly 4K screens, so we'll be able to hit this good path
            // on these devices. On Marshmallow, we can start changing to 4K manually but no
            // 4K devices run 6.0 at the moment.
            Point screenSize = new Point(0, 0);
            display.getSize(screenSize);

            double screenAspectRatio = ((double)screenSize.y) / screenSize.x;
            double streamAspectRatio = ((double)prefConfig.height) / prefConfig.width;
            if (Math.abs(screenAspectRatio - streamAspectRatio) < 0.001) {
                LimeLog.info("Stream has compatible aspect ratio with output display");
                aspectRatioMatch = true;
            }
        }

        if (prefConfig.stretchVideo || aspectRatioMatch) {
            // Set the surface to the size of the video
            streamView.getHolder().setFixedSize(prefConfig.width, prefConfig.height);
        }
        else {
            // Set the surface to scale based on the aspect ratio of the stream
            streamView.setDesiredAspectRatio((double)prefConfig.width / (double)prefConfig.height);
        }

        // Set the desired refresh rate that will get passed into setFrameRate() later
        desiredRefreshRate = displayRefreshRate;

        if (getPackageManager().hasSystemFeature(PackageManager.FEATURE_TELEVISION) ||
                getPackageManager().hasSystemFeature(PackageManager.FEATURE_LEANBACK)) {
            // TVs may take a few moments to switch refresh rates, and we can probably assume
            // it will be eventually activated.
            // TODO: Improve this
            return displayRefreshRate;
        }
        else {
            // Use the lower of the current refresh rate and the selected refresh rate.
            // The preferred refresh rate may not actually be applied (ex: Battery Saver mode).
            return Math.min(getWindowManager().getDefaultDisplay().getRefreshRate(), displayRefreshRate);
        }
    }

    @SuppressLint("InlinedApi")
    private final Runnable hideSystemUi = new Runnable() {
            @Override
            public void run() {
                // TODO: Do we want to use WindowInsetsController here on R+ instead of
                // SYSTEM_UI_FLAG_IMMERSIVE_STICKY? They seem to do the same thing as of S...

                // In multi-window mode on N+, we need to drop our layout flags or we'll
                // be drawing underneath the system UI.
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N && isInMultiWindowMode()) {
                    Game.this.getWindow().getDecorView().setSystemUiVisibility(
                            View.SYSTEM_UI_FLAG_LAYOUT_STABLE);
                }
                else {
                    // Use immersive mode
                    Game.this.getWindow().getDecorView().setSystemUiVisibility(
                            View.SYSTEM_UI_FLAG_LAYOUT_STABLE |
                            View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION |
                            View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN |
                            View.SYSTEM_UI_FLAG_HIDE_NAVIGATION |
                            View.SYSTEM_UI_FLAG_FULLSCREEN |
                            View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY);
                }
            }
    };

    private void hideSystemUi(int delay) {
        Handler h = getWindow().getDecorView().getHandler();
        if (h != null) {
            h.removeCallbacks(hideSystemUi);
            h.postDelayed(hideSystemUi, delay);
        }
    }

    @Override
    @TargetApi(Build.VERSION_CODES.N)
    public void onMultiWindowModeChanged(boolean isInMultiWindowMode) {
        super.onMultiWindowModeChanged(isInMultiWindowMode);

        // In multi-window, we don't want to use the full-screen layout
        // flag. It will cause us to collide with the system UI.
        // This function will also be called for PiP so we can cover
        // that case here too.
        if (isInMultiWindowMode) {
            getWindow().clearFlags(WindowManager.LayoutParams.FLAG_FULLSCREEN);
            decoderRenderer.notifyVideoBackground();
        }
        else {
            getWindow().addFlags(WindowManager.LayoutParams.FLAG_FULLSCREEN);
            decoderRenderer.notifyVideoForeground();
        }

        // Correct the system UI visibility flags
        hideSystemUi(50);
    }

    @Override
    @TargetApi(Build.VERSION_CODES.O)
    public void onPictureInPictureModeChanged(boolean isInPictureInPictureMode,
                                              android.content.res.Configuration newConfig) {
        super.onPictureInPictureModeChanged(isInPictureInPictureMode, newConfig);
        updateInputHints();
        if (isInPictureInPictureMode) {
            stopRemoteMicrophone();
            startBackgroundStreamService();
        }
    }

    @Override
    protected void onDestroy() {
        dismissTvReconnect();
        if (streamView != null) streamView.removeCallbacks(panFrame);
        panFrameTime = 0;
        if (inputHints != null) { inputHints.close(); inputHints = null; }
        stopRemoteMicrophone();
        autoBitrateHandler.removeCallbacks(autoBitrateStableSample);
        autoBitrateHandler.removeCallbacks(restoreInviteBitrate);
        autoBitrateHandler.removeCallbacks(contentAdaptiveControlRetry);
        reconnectHandler.removeCallbacksAndMessages(null);
        if (inviteRecoveryWorker != null) inviteRecoveryWorker.interrupt();

        if (keyboardLayoutRoot != null && keyboardLayoutListener != null) {
            keyboardLayoutRoot.getViewTreeObserver()
                    .removeOnGlobalLayoutListener(keyboardLayoutListener);
        }

        if (KeyInterceptorService.instance != null) {
            KeyInterceptorService.instance.updateKeyFiltering(false);
        }

        if (activeInstance == this) {
            activeInstance = null;
        }
        if (!attemptedConnection && conn != null) {
            final NvConnection prelaunched = conn;
            new Thread(() -> prelaunched.stop(true), "PiuLinkPrelaunchCleanup").start();
        }

        super.onDestroy();

        if (controllerHandler != null) {
            controllerHandler.destroy();
        }
        if (keyboardTranslator != null) {
            InputManager inputManager = (InputManager) getSystemService(Context.INPUT_SERVICE);
            inputManager.unregisterInputDeviceListener(keyboardTranslator);
        }

        if (lowLatencyWifiLock != null) {
            lowLatencyWifiLock.release();
        }
        if (highPerfWifiLock != null) {
            highPerfWifiLock.release();
        }

        if (connectedToUsbDriverService) {
            // Unbind from the discovery service
            unbindService(usbDriverServiceConnection);
        }

        // Destroy the capture provider
        cursorHandler.removeCallbacksAndMessages(null);
        inputCaptureProvider.destroy();
        if (replacementStreamIntent != null) {
            Intent replacement = replacementStreamIntent;
            android.content.Context appContext = getApplicationContext();
            new Handler(Looper.getMainLooper()).post(() -> appContext.startActivity(replacement));
        }
    }

    @Override
    protected void onResume() {
        super.onResume();

        activityResumed = true;
        if (connected) {
            boolean previousTrackpad = prefConfig.touchscreenTrackpad;
            prefConfig.reloadTouchPreferences(this);
            if (previousTrackpad != prefConfig.touchscreenTrackpad) {
                applyTouchMode(prefConfig.touchscreenTrackpad);
            }
        }
        updateInputHints();
        startGrantedMicrophone();
        updateMicControls();
        activeInstance = this;
        backgroundTransitionRequested = false;
        streamPageStopped = false;
        stopBackgroundStreamService();

        if (prefConfig.keyboardInterceptor && !KeyInterceptorService.isServiceRunning) {
            Toast.makeText(this, "Warning: Keyboard Interceptor is enabled in settings, but the Accessibility Service is not running. Please toggle it off/on in system Accessibility Settings.", Toast.LENGTH_LONG).show();
        }

        // Enable key filtering when stream begins
        if (prefConfig.keyboardInterceptor && KeyInterceptorService.instance != null) {
            syncKeyboardOwner();
        }
    }

    @Override
    protected void onPause() {
        activityResumed = false;
        hidePcKeyboard();
        updateInputHints();
        if (remoteMic != null) stopRemoteMicrophone();
        else updateMicControls();
        releaseForwardedKeys();
        syncKeyboardOwner();
        if (streamView != null) streamView.invalidateInputSession();
        if (isFinishing()) {
            if (activeInstance == this) {
                activeInstance = null;
            }

            // Stop any further input device notifications before we lose focus (and pointer capture)
            if (controllerHandler != null) {
                controllerHandler.stop();
            }

            // Ungrab input to prevent further input device notifications
            setInputGrabState(false);
        }

        super.onPause();
    }

    @Override
    protected void onStop() {
        stopRemoteMicrophone();
        detachStreamDisplayControls();
        com.limelight.piulink.MonitorSelection.cancel(this);
        com.limelight.piulink.MonitorSelection.release(this, getIntent().getStringExtra(EXTRA_HOST),
                getIntent().getStringExtra(EXTRA_DISPLAY_PREPARATION));
        getIntent().removeExtra(EXTRA_DISPLAY_PREPARATION);
        if (backgroundSession != null) stopBackgroundStreamService();
        streamPageStopped = true;
        dismissTvReconnect();
        displayedFailureDialog = true;
        reconnectHandler.removeCallbacksAndMessages(null);
        if (inviteRecoveryWorker != null) {
            inviteRecoveryWorker.interrupt();
            inviteRecoveryWorker = null;
        }
        autoBitrateHandler.removeCallbacks(autoBitrateStableSample);

        if (KeyInterceptorService.instance != null) {
            KeyInterceptorService.instance.updateKeyFiltering(false);
        }

        super.onStop();

        SpinnerDialog.closeDialogs(this);
        Dialog.closeDialogs(this);

        if (virtualController != null) {
            virtualController.hide();
        }

        if (conn != null) {
            int videoFormat = decoderRenderer.getActiveVideoFormat();

            displayedFailureDialog = true;
            stopConnection(null, !television);

            if (prefConfig.enableLatencyToast) {
                int averageEndToEndLat = decoderRenderer.getAverageEndToEndLatency();
                int averageDecoderLat = decoderRenderer.getAverageDecoderLatency();
                String message = null;
                if (averageEndToEndLat > 0) {
                    message = getResources().getString(R.string.conn_client_latency)+" "+averageEndToEndLat+" ms";
                    if (averageDecoderLat > 0) {
                        message += " ("+getResources().getString(R.string.conn_client_latency_hw)+" "+averageDecoderLat+" ms)";
                    }
                }
                else if (averageDecoderLat > 0) {
                    message = getResources().getString(R.string.conn_hardware_latency)+" "+averageDecoderLat+" ms";
                }

                // Add the video codec to the post-stream toast
                if (message != null) {
                    message += " [";

                    if ((videoFormat & MoonBridge.VIDEO_FORMAT_MASK_H264) != 0) {
                        message += "H.264";
                    }
                    else if ((videoFormat & MoonBridge.VIDEO_FORMAT_MASK_H265) != 0) {
                        message += "HEVC";
                    }
                    else if ((videoFormat & MoonBridge.VIDEO_FORMAT_MASK_AV1) != 0) {
                        message += "AV1";
                    }
                    else {
                        message += "UNKNOWN";
                    }

                    if ((videoFormat & MoonBridge.VIDEO_FORMAT_MASK_10BIT) != 0) {
                        message += " HDR";
                    }

                    message += "]";
                }

                if (message != null) {
                    Toast.makeText(this, message, Toast.LENGTH_LONG).show();
                }
            }

            // Clear the tombstone count if we terminated normally
            if (!reportedCrash && tombstonePrefs.getInt("CrashCount", 0) != 0) {
                tombstonePrefs.edit()
                        .putInt("CrashCount", 0)
                        .putInt("LastNotifiedCrashCount", 0)
                        .apply();
            }
        }

        finish();
    }

    private void setInputGrabState(boolean grab) {
        mouseInputStats.reset();
        touchInputStats.reset();
        relativeMouseMotion.reset();
        if (!grab) {
            releaseForwardedKeys();
            releaseActiveShortcutRailChord();
        }

        // Grab/ungrab the mouse cursor
        if (grab) {
            enableStreamInputCapture();

            // Enabling capture may hide the cursor again, so
            // we will need to show it again.
            if (cursorVisible) {
                inputCaptureProvider.showCursor();
            }
        }
        else {
            inputCaptureProvider.disableCapture();
        }

        // Grab/ungrab system keyboard shortcuts
        setMetaKeyCaptureState(grab);

        grabbedInput = grab;
        syncKeyboardOwner();
    }

    private final Runnable toggleGrab = new Runnable() {
        @Override
        public void run() {
            setInputGrabState(!grabbedInput);
        }
    };

    // Returns true if the key stroke was consumed
    private boolean handleSpecialKeys(int androidKeyCode, boolean down) {
        int modifierMask = 0;
        int nonModifierKeyCode = KeyEvent.KEYCODE_UNKNOWN;

        if (androidKeyCode == KeyEvent.KEYCODE_CTRL_LEFT ||
            androidKeyCode == KeyEvent.KEYCODE_CTRL_RIGHT) {
            modifierMask = KeyboardPacket.MODIFIER_CTRL;
        }
        else if (androidKeyCode == KeyEvent.KEYCODE_SHIFT_LEFT ||
                 androidKeyCode == KeyEvent.KEYCODE_SHIFT_RIGHT) {
            modifierMask = KeyboardPacket.MODIFIER_SHIFT;
        }
        else if (androidKeyCode == KeyEvent.KEYCODE_ALT_LEFT ||
                 androidKeyCode == KeyEvent.KEYCODE_ALT_RIGHT) {
            modifierMask = KeyboardPacket.MODIFIER_ALT;
        }
        else if (androidKeyCode == KeyEvent.KEYCODE_META_LEFT ||
                androidKeyCode == KeyEvent.KEYCODE_META_RIGHT) {
            modifierMask = KeyboardPacket.MODIFIER_META;
        }
        else {
            nonModifierKeyCode = androidKeyCode;
        }

        if (down) {
            this.modifierFlags |= modifierMask;
        }
        else {
            this.modifierFlags &= ~modifierMask;
        }

        // Handle the special combos on the key up
        if (waitingForAllModifiersUp || specialKeyCode != KeyEvent.KEYCODE_UNKNOWN) {
            if (specialKeyCode == androidKeyCode) {
                // If this is a key up for the special key itself, eat that because the host never saw the original key down
                return true;
            }
            else if (modifierFlags != 0) {
                // While we're waiting for modifiers to come up, eat all key downs and allow all key ups to pass
                return down;
            }
            else {
                // When all modifiers are up, perform the special action
                switch (specialKeyCode) {
                    // Toggle input grab
                    case KeyEvent.KEYCODE_Z:
                        Handler h = getWindow().getDecorView().getHandler();
                        if (h != null) {
                            h.postDelayed(toggleGrab, 250);
                        }
                        break;

                    // Quit
                    case KeyEvent.KEYCODE_Q:
                        finish();
                        break;

                    case KeyEvent.KEYCODE_M:
                        runOnUiThread(() -> quickSwitchCapture(0, 0));
                        break;

                    // Toggle cursor visibility
                    case KeyEvent.KEYCODE_C:
                        if (!grabbedInput) {
                            enableStreamInputCapture();
                            grabbedInput = true;
                        }
                        cursorVisible = !cursorVisible;
                        if (cursorVisible) {
                            inputCaptureProvider.showCursor();
                        } else {
                            inputCaptureProvider.hideCursor();
                        }
                        break;

                    default:
                        break;
                }

                // Reset special key state
                specialKeyCode = KeyEvent.KEYCODE_UNKNOWN;
                waitingForAllModifiersUp = false;
            }
        }
        // Check if Ctrl+Alt+Shift is down when a non-modifier key is pressed
        else if ((modifierFlags & (KeyboardPacket.MODIFIER_CTRL | KeyboardPacket.MODIFIER_ALT | KeyboardPacket.MODIFIER_SHIFT)) ==
                (KeyboardPacket.MODIFIER_CTRL | KeyboardPacket.MODIFIER_ALT | KeyboardPacket.MODIFIER_SHIFT) &&
                (down && nonModifierKeyCode != KeyEvent.KEYCODE_UNKNOWN)) {
            switch (androidKeyCode) {
                case KeyEvent.KEYCODE_Z:
                case KeyEvent.KEYCODE_Q:
                case KeyEvent.KEYCODE_C:
                case KeyEvent.KEYCODE_M:
                    // Remember that a special key combo was activated, so we can consume all key
                    // events until the modifiers come up
                    specialKeyCode = androidKeyCode;
                    waitingForAllModifiersUp = true;
                    return true;

                default:
                    // This isn't a special combo that we consume on the client side
                    return false;
            }
        }

        // Not a special combo
        return false;
    }

    // We cannot simply use modifierFlags for all key event processing, because
    // some IMEs will not generate real key events for pressing Shift. Instead
    // they will simply send key events with isShiftPressed() returning true,
    // and we will need to send the modifier flag ourselves.
    private byte getModifierState(KeyEvent event) {
        // Start with the global modifier state to ensure we cover the case
        // detailed in https://github.com/moonlight-stream/moonlight-android/issues/840
        byte modifiers = keyOwners.modifiers();
        int meta = event.getMetaState();
        if (event.isCtrlPressed()) modifiers |= mappedMeta(meta, KeyEvent.KEYCODE_CTRL_LEFT, KeyEvent.KEYCODE_CTRL_RIGHT, KeyEvent.META_CTRL_LEFT_ON, KeyEvent.META_CTRL_RIGHT_ON);
        if (event.isShiftPressed()) modifiers |= mappedMeta(meta, KeyEvent.KEYCODE_SHIFT_LEFT, KeyEvent.KEYCODE_SHIFT_RIGHT, KeyEvent.META_SHIFT_LEFT_ON, KeyEvent.META_SHIFT_RIGHT_ON);
        if (event.isAltPressed()) modifiers |= mappedMeta(meta, KeyEvent.KEYCODE_ALT_LEFT, KeyEvent.KEYCODE_ALT_RIGHT, KeyEvent.META_ALT_LEFT_ON, KeyEvent.META_ALT_RIGHT_ON);
        if (event.isMetaPressed()) modifiers |= mappedMeta(meta, KeyEvent.KEYCODE_META_LEFT, KeyEvent.KEYCODE_META_RIGHT, KeyEvent.META_META_LEFT_ON, KeyEvent.META_META_RIGHT_ON);
        return modifiers;
    }

    private byte mappedMeta(int meta, int left, int right, int leftMask, int rightMask) {
        byte mask = 0;
        if ((meta & leftMask) != 0 || (meta & (leftMask | rightMask)) == 0)
            mask |= com.limelight.piulink.KeyboardCustomization.modifier(keySettings.target(left));
        if ((meta & rightMask) != 0)
            mask |= com.limelight.piulink.KeyboardCustomization.modifier(keySettings.target(right));
        return mask;
    }

    private synchronized void sendOwnedKey(int device, int source, int target, short wire, boolean down, byte flags, KeyEvent event) {
        byte mod = com.limelight.piulink.KeyboardCustomization.modifier(target);
        boolean send = down ? keyOwners.press(device, source, wire, mod) : keyOwners.release(device, source, wire);
        if (send) sendTrackedKeyboardInput(wire, down ? KeyboardPacket.KEY_DOWN : KeyboardPacket.KEY_UP,
                event == null ? keyOwners.modifiers() : getModifierState(event), flags);
    }

    public boolean isInputGrabbed() {
        return grabbedInput;
    }

    public boolean isSessionActive() {
        return connected && conn != null && grabbedInput && activityResumed && hasWindowFocus()
                && !streamMenuOpen && !shortcutRailOpen && !leavingStream
                && !(inPictureInPicture());
    }

    private final com.limelight.piulink.RemoteKeyboardState forwardedKeys = new com.limelight.piulink.RemoteKeyboardState();

    private synchronized void sendTrackedKeyboardInput(short key, byte direction, byte modifiers, byte flags) {
        if (conn == null || !connected) return;
        if (!forwardedKeys.accept(key, direction == KeyboardPacket.KEY_DOWN, flags)) return;
        conn.sendKeyboardInput(key, direction, modifiers, flags);
    }

    private synchronized void releaseForwardedKeys() {
        java.util.Map<Short, Byte> releases = forwardedKeys.releaseAll();
        if (conn != null && connected) {
            for (java.util.Map.Entry<Short, Byte> key : releases.entrySet())
                conn.sendKeyboardInput(key.getKey(), KeyboardPacket.KEY_UP, (byte) 0, key.getValue());
        }
        keyOwners.clear();
        modifierFlags = 0;
    }

    private void syncKeyboardOwner() {
        if (KeyInterceptorService.instance != null)
            KeyInterceptorService.instance.updateKeyFiltering(prefConfig != null &&
                    prefConfig.keyboardInterceptor && isSessionActive());
    }

    private boolean canSendRemoteText() {
        return !streamMenuOpen && streamInputAvailable();
    }

    private void sendClipboardTextToHost() {
        android.content.ClipboardManager clipboard =
                (android.content.ClipboardManager) getSystemService(Context.CLIPBOARD_SERVICE);
        if (clipboard == null || !clipboard.hasPrimaryClip()) {
            Toast.makeText(this, R.string.stream_clipboard_empty, Toast.LENGTH_SHORT).show();
            return;
        }
        android.content.ClipData clip = clipboard.getPrimaryClip();
        if (clip == null || clip.getItemCount() == 0) {
            Toast.makeText(this, R.string.stream_clipboard_empty, Toast.LENGTH_SHORT).show();
            return;
        }
        CharSequence raw = clip.getItemAt(0).coerceToText(this);
        String text = raw == null ? "" : raw.toString();
        if (text.isEmpty()) {
            Toast.makeText(this, R.string.stream_clipboard_empty, Toast.LENGTH_SHORT).show();
            return;
        }
        if (conn == null || !connected) {
            return;
        }
        conn.sendUtf8Text(text);
        Toast.makeText(this, R.string.stream_clipboard_sent, Toast.LENGTH_SHORT).show();
    }

    private boolean streamInputAvailable() {
        return conn != null && connected && activityResumed && hasWindowFocus()
                && !shortcutRailOpen && !leavingStream
                && !(inPictureInPicture());
    }

    public boolean handleAccessibilityKeyEvent(KeyEvent event) {
        if (!isSessionActive()) return false;
        if (handleTvMenuKey(event)) return true;
        if (event.getAction() == KeyEvent.ACTION_DOWN) {
            return handleKeyDown(event);
        } else if (event.getAction() == KeyEvent.ACTION_UP) {
            return handleKeyUp(event);
        }
        return false;
    }

    private boolean isKeyboardKey(int keyCode) {
        // Exclude gamepad buttons
        if (KeyEvent.isGamepadButton(keyCode)) return false;
        if (keyCode >= KeyEvent.KEYCODE_DPAD_UP && keyCode <= KeyEvent.KEYCODE_DPAD_CENTER) return false;
        
        // Exclude system keys that the service does not consume
        if (keyCode == KeyEvent.KEYCODE_POWER ||
            keyCode == KeyEvent.KEYCODE_VOLUME_UP ||
            keyCode == KeyEvent.KEYCODE_VOLUME_DOWN ||
            keyCode == KeyEvent.KEYCODE_VOLUME_MUTE ||
            keyCode == KeyEvent.KEYCODE_HOME ||
            keyCode == KeyEvent.KEYCODE_BACK) {
            return false;
        }
        
        return true;
    }

    @Override
    public boolean dispatchKeyEvent(KeyEvent event) {
        int keyCode = event.getKeyCode();
        if (handleTvMenuKey(event)) return true;
        if (television && dispatchTvStreamKey(event)) return true;
        // Some Android TV controller mappings expose the physical east button by its Linux
        // scan code but rewrite or omit KEYCODE_BUTTON_B. Accept both representations.
        boolean gamepadBack = television ? TvStreamKeys.east(keyCode, event.getScanCode(), inputSources(event))
                : keyCode == KeyEvent.KEYCODE_BUTTON_B || event.getScanCode() == 305;
        if (gamepadBack) {
            LimeLog.info("Stream Activity received gamepad Back/B: key=" + keyCode +
                    " scan=" + event.getScanCode() + " action=" + event.getAction() +
                    " device=" + event.getDeviceId() + " source=" + event.getSource() +
                    " menuOpen=" + streamMenuOpen + " railOpen=" + shortcutRailOpen +
                    " leaving=" + leavingStream);
        }
        if (!television && keyCode == KeyEvent.KEYCODE_BACK &&
                SystemClock.uptimeMillis() < suppressOverlayFallbackUntilMs) {
            return true;
        }
        if (!television && keyCode == KeyEvent.KEYCODE_DPAD_CENTER &&
                SystemClock.uptimeMillis() < suppressOverlayFallbackUntilMs) {
            return true;
        }
        if (keyCode == KeyEvent.KEYCODE_DPAD_LEFT ||
                keyCode == KeyEvent.KEYCODE_DPAD_RIGHT) {
            LimeLog.info("Stream Activity received DPAD: key=" + keyCode +
                    " action=" + event.getAction() + " device=" + event.getDeviceId() +
                    " source=" + event.getSource() + " railOpen=" + shortcutRailOpen);
        }

        if ((streamMenuOpen || shortcutRailOpen) &&
                (keyCode == KeyEvent.KEYCODE_DPAD_UP ||
                        keyCode == KeyEvent.KEYCODE_DPAD_DOWN)) {
            if (event.getAction() == KeyEvent.ACTION_DOWN && event.getRepeatCount() == 0) {
                moveOverlayFocus(keyCode == KeyEvent.KEYCODE_DPAD_DOWN ? 1 : -1);
            }
            return true;
        }

        if ((streamMenuOpen || shortcutRailOpen) &&
                (keyCode == KeyEvent.KEYCODE_BUTTON_A ||
                        keyCode == KeyEvent.KEYCODE_DPAD_CENTER ||
                        keyCode == KeyEvent.KEYCODE_ENTER ||
                        keyCode == KeyEvent.KEYCODE_NUMPAD_ENTER)) {
            if (event.getAction() == KeyEvent.ACTION_DOWN && event.getRepeatCount() == 0) {
                View focused = getCurrentFocus();
                if (focused != null) {
                    focused.performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY);
                    focused.performClick();
                    LimeLog.info("Activated overlay focus with key=" + keyCode);
                }
                if (keyCode == KeyEvent.KEYCODE_BUTTON_A) {
                    suppressOverlayFallbackUntilMs = SystemClock.uptimeMillis() + 750;
                }
            }
            return true;
        }

        if (streamMenuOpen &&
                (keyCode == KeyEvent.KEYCODE_DPAD_LEFT || keyCode == KeyEvent.KEYCODE_DPAD_RIGHT)) {
            if (event.getAction() == KeyEvent.ACTION_DOWN && event.getRepeatCount() == 0) {
                moveStreamMenuHorizontal(keyCode == KeyEvent.KEYCODE_DPAD_RIGHT ? 1 : -1);
            }
            return true;
        }

        if (streamMenuOpen && (keyCode == KeyEvent.KEYCODE_BACK || keyCode == KeyEvent.KEYCODE_ESCAPE || gamepadBack)) {
            if (event.getAction() == KeyEvent.ACTION_DOWN && event.getRepeatCount() == 0) {
                if (gamepadBack) {
                    suppressOverlayFallbackUntilMs = SystemClock.uptimeMillis() + 750;
                }
                setStreamMenuOpen(false, true);
                streamView.requestFocus();
                LimeLog.info("Closed stream menu panel with key=" + keyCode);
            }
            return true;
        }

        if (shortcutRailOpen && (keyCode == KeyEvent.KEYCODE_DPAD_LEFT ||
                keyCode == KeyEvent.KEYCODE_BACK || keyCode == KeyEvent.KEYCODE_ESCAPE || gamepadBack)) {
            if (event.getAction() == KeyEvent.ACTION_DOWN && event.getRepeatCount() == 0) {
                if (gamepadBack) {
                    suppressOverlayFallbackUntilMs = SystemClock.uptimeMillis() + 750;
                }
                releaseActiveShortcutRailChord();
                setShortcutRailOpen(false, true);
                streamView.requestFocus();
                LimeLog.info("Closed shortcut rail with key=" + keyCode);
            }
            return true;
        }

        if (!television && !streamMenuOpen && !shortcutRailOpen && gamepadBack) {
            if (event.getAction() == KeyEvent.ACTION_DOWN && event.getRepeatCount() == 0) {
                suppressOverlayFallbackUntilMs = SystemClock.uptimeMillis() + 750;
                onBackPressed();
            }
            return true;
        }

        // Focus is not guaranteed to remain on StreamView on Android TV (SurfaceView and
        // vendor input-method implementations frequently move it). Reserve left/right at
        // the Activity boundary for TV remotes only. A gamepad D-pad belongs to the streamed
        // game and must never open an edge overlay.
        if (!shortcutRailOpen && !streamMenuOpen &&
                handleStreamOverlayNavigation(keyCode, event)) {
            return true;
        }
        return super.dispatchKeyEvent(event);
    }

    @Override
    public boolean onKeyDown(int keyCode, KeyEvent event) {
        // A consumed accessibility event never reaches this callback. Events delivered here
        // belong to the Activity, including when filtering was refused or disconnected.
        return handleKeyDown(event) || super.onKeyDown(keyCode, event);
    }

    @Override
    public boolean handleKeyDown(KeyEvent event) {
        if (!canSendRemoteText()) return false;
        // Pass-through virtual navigation keys
        if ((event.getFlags() & KeyEvent.FLAG_VIRTUAL_HARD_KEY) != 0) {
            return false;
        }

        // Handle a synthetic back button event that some Android OS versions
        // create as a result of a right-click. This event WILL repeat if
        // the right mouse button is held down, so we ignore those.
        int eventSource = event.getSource();
        if ((eventSource == InputDevice.SOURCE_MOUSE ||
                eventSource == InputDevice.SOURCE_MOUSE_RELATIVE) &&
                event.getKeyCode() == KeyEvent.KEYCODE_BACK) {

            // Send the right mouse button event if mouse back and forward
            // are disabled. If they are enabled, handleMotionEvent() will take
            // care of this.
            if (!prefConfig.mouseNavButtons && conn != null) {
                conn.sendMouseButtonDown(MouseButtonPacket.BUTTON_RIGHT);
            }

            // Always return true, otherwise the back press will be propagated
            // up to the parent and finish the activity.
            return true;
        }

        boolean handled = false;

        if (ControllerHandler.isGameControllerDevice(event.getDevice())) {
            // Always try the controller handler first, unless it's an alphanumeric keyboard device.
            // Otherwise, controller handler will eat keyboard d-pad events.
            handled = controllerHandler.handleButtonDown(event);
        }

        // Try the keyboard handler if it wasn't handled as a game controller
        if (!handled) {
            // Let this method take duplicate key down events
            if (handleSpecialKeys(event.getKeyCode(), true)) {
                return true;
            }

            // Pass through keyboard input if we're not grabbing
            if (!grabbedInput) {
                return false;
            }

            // We'll send it as a raw key event if we have a key mapping, otherwise we'll send it
            // as UTF-8 text (if it's a printable character).
            int source = event.getKeyCode();
            int target = keySettings.target(source);
            int layoutDevice = target == source ? event.getDeviceId() : -1;
            short translated = keyboardTranslator.translate(target, layoutDevice);
            byte flags = target != source || keyboardTranslator.hasNormalizedMapping(source, layoutDevice) ? 0 : MoonBridge.SS_KBE_FLAG_NON_NORMALIZED;
            if (translated == 0) {
                // Make sure it has a valid Unicode representation and it's not a dead character
                // (which we don't support). If those are true, we can send it as UTF-8 text.
                //
                // NB: We need to be sure this happens before the getRepeatCount() check because
                // UTF-8 events don't auto-repeat on the host side.
                int unicodeChar = event.getUnicodeChar();
                if ((unicodeChar & KeyCharacterMap.COMBINING_ACCENT) == 0 && (unicodeChar & KeyCharacterMap.COMBINING_ACCENT_MASK) != 0) {
                    if (conn != null) {
                        if (canSendRemoteText() && Character.isValidCodePoint(unicodeChar))
                            conn.sendUtf8Text(new String(Character.toChars(unicodeChar)));
                    }
                    return true;
                }

                return false;
            }

            // Android generates repeated ACTION_DOWN events while a hardware key is held.
            // The host handles normal repeats itself, but Alt+Tab is special: repeating Tab
            // while Alt remains down is what advances the Windows task switcher.
            if (event.getRepeatCount() > 0) {
                byte modifiers = getModifierState(event);
                if (target == KeyEvent.KEYCODE_TAB &&
                        (modifiers & KeyboardPacket.MODIFIER_ALT) != 0 &&
                        conn != null) {
                    sendTrackedKeyboardInput(translated, KeyboardPacket.KEY_UP, modifiers,
                            flags);
                    sendTrackedKeyboardInput(translated, KeyboardPacket.KEY_DOWN, modifiers,
                            flags);
                }
                return true;
            }

            if (conn != null) {
                sendOwnedKey(event.getDeviceId(), source, target, translated, true, flags, event);
            }
        }

        return true;
    }

    @Override
    public boolean onKeyUp(int keyCode, KeyEvent event) {
        // See onKeyDown: never infer ownership from service process liveness.
        return handleKeyUp(event) || super.onKeyUp(keyCode, event);
    }

    @Override
    public boolean handleKeyUp(KeyEvent event) {
        if (!canSendRemoteText()) return false;
        // Pass-through virtual navigation keys
        if ((event.getFlags() & KeyEvent.FLAG_VIRTUAL_HARD_KEY) != 0) {
            return false;
        }

        // Handle a synthetic back button event that some Android OS versions
        // create as a result of a right-click.
        int eventSource = event.getSource();
        if ((eventSource == InputDevice.SOURCE_MOUSE ||
                eventSource == InputDevice.SOURCE_MOUSE_RELATIVE) &&
                event.getKeyCode() == KeyEvent.KEYCODE_BACK) {

            // Send the right mouse button event if mouse back and forward
            // are disabled. If they are enabled, handleMotionEvent() will take
            // care of this.
            if (!prefConfig.mouseNavButtons) {
                conn.sendMouseButtonUp(MouseButtonPacket.BUTTON_RIGHT);
            }

            // Always return true, otherwise the back press will be propagated
            // up to the parent and finish the activity.
            return true;
        }

        boolean handled = false;
        if (ControllerHandler.isGameControllerDevice(event.getDevice())) {
            // Always try the controller handler first, unless it's an alphanumeric keyboard device.
            // Otherwise, controller handler will eat keyboard d-pad events.
            handled = controllerHandler.handleButtonUp(event);
        }

        // Try the keyboard handler if it wasn't handled as a game controller
        if (!handled) {
            if (handleSpecialKeys(event.getKeyCode(), false)) {
                return true;
            }

            // Pass through keyboard input if we're not grabbing
            if (!grabbedInput) {
                return false;
            }

            int source = event.getKeyCode();
            int target = keySettings.target(source);
            int layoutDevice = target == source ? event.getDeviceId() : -1;
            short translated = keyboardTranslator.translate(target, layoutDevice);
            byte flags = target != source || keyboardTranslator.hasNormalizedMapping(source, layoutDevice) ? 0 : MoonBridge.SS_KBE_FLAG_NON_NORMALIZED;
            if (translated == 0) {
                // If we sent this event as UTF-8 on key down, also report that it was handled
                // when we get the key up event for it.
                int unicodeChar = event.getUnicodeChar();
                return (unicodeChar & KeyCharacterMap.COMBINING_ACCENT) == 0 && (unicodeChar & KeyCharacterMap.COMBINING_ACCENT_MASK) != 0;
            }

            if (conn != null) {
                sendOwnedKey(event.getDeviceId(), source, target, translated, false, flags, event);
            }
        }

        return true;
    }

    @Override
    public boolean onKeyMultiple(int keyCode, int repeatCount, KeyEvent event) {
        return handleKeyMultiple(event) || super.onKeyMultiple(keyCode, repeatCount, event);
    }

    private boolean handleKeyMultiple(KeyEvent event) {
        if (!canSendRemoteText()) return false;
        // We can receive keys from a software keyboard that don't correspond to any existing
        // KEYCODE value. Android will give those to us as an ACTION_MULTIPLE KeyEvent.
        //
        // Despite the fact that the Android docs say this is unused since API level 29, these
        // events are still sent as of Android 13 for the above case.
        //
        // For other cases of ACTION_MULTIPLE, we will not report those as handled so hopefully
        // they will be passed to us again as regular singular key events.
        if (event.getKeyCode() != KeyEvent.KEYCODE_UNKNOWN || event.getCharacters() == null) {
            return false;
        }

        conn.sendUtf8Text(event.getCharacters());
        return true;
    }

    @Override
    public void handleTextInput(CharSequence text) {
        if (canSendRemoteText() && text != null) conn.sendUtf8Text(text.toString());
    }

    private TouchContext getTouchContext(int actionIndex)
    {
        if (actionIndex < touchContextMap.length) {
            return touchContextMap[actionIndex];
        }
        else {
            return null;
        }
    }

    private void onRemoteTap() { if (inputHints != null) inputHints.tapped(); }
    private boolean inPictureInPicture() {
        return Build.VERSION.SDK_INT >= Build.VERSION_CODES.N && isInPictureInPictureMode();
    }

    private void updateInputHints() {
        if (inputHints != null) inputHints.setRunning(connected && activityResumed && !leavingStream && !inPictureInPicture());
    }
    private boolean canAutoShowKeyboard() {
        return prefConfig.autoTextKeyboard && canSendRemoteText() && !softwareKeyboardVisible && !hasPhysicalKeyboard();
    }

    private void enableStreamInputCapture() {
        inputCaptureProvider.enableCapture(cursorVisible && !touchCursorActive);
    }

    private boolean hasPhysicalKeyboard() {
        Configuration config = getResources().getConfiguration();
        if (config.keyboard == Configuration.KEYBOARD_QWERTY &&
                config.hardKeyboardHidden == Configuration.HARDKEYBOARDHIDDEN_NO) return true;
        for (int id : InputDevice.getDeviceIds()) {
            InputDevice device = InputDevice.getDevice(id);
            if (device != null && !device.isVirtual() && device.getKeyboardType() == InputDevice.KEYBOARD_TYPE_ALPHABETIC &&
                    device.supportsSource(InputDevice.SOURCE_KEYBOARD)) return true;
        }
        return false;
    }

    @Override
    public void toggleKeyboard() {
        if (inputHints != null) inputHints.cancelTap();
        openSoftwareKeyboard(false);
    }

    private void openSoftwareKeyboard(boolean automatic) {
        // Both edge menus and the gesture use this entry point. A visible rail owns
        // input and canSendRemoteText() rejects IME commits until it has closed.
        releaseActiveShortcutRailChord();
        setStreamMenuOpen(false, false);
        setShortcutRailOpen(false, false);
        updateSoftwareKeyboardState();
        if (automatic && (softwareKeyboardVisible || !canAutoShowKeyboard())) return;
        if (usePcKeyboard) {
            if (pcKeyboardVisible()) {
                if (!automatic) hidePcKeyboard();
            } else if (canSendRemoteText()) showPcKeyboard();
            return;
        }
        LimeLog.info(softwareKeyboardVisible ? "Hiding software keyboard" : "Showing software keyboard");
        // Release pointer capture before opening the IME. On some Android 16 devices, the
        // first IME window is visible but cannot receive touch while capture is still active.
        inputCaptureProvider.disableCapture();

        InputMethodManager inputManager =
                (InputMethodManager) getSystemService(Context.INPUT_METHOD_SERVICE);
        if (softwareKeyboardVisible) {
            inputManager.hideSoftInputFromWindow(streamView.getWindowToken(), 0);
            streamView.setTextInputEnabled(false);
            return;
        }

        // StreamView exposes an InputConnection that forwards committed IME text to the PC.
        // Explicitly restart and show the IME instead of toggleSoftInput(), whose behavior is
        // inconsistent when an overlay button temporarily owned focus.
        streamView.setTextInputEnabled(true);
        streamView.requestFocus();
        inputManager.restartInput(streamView);
        streamView.postDelayed(() -> {
            if (!canSendRemoteText() || !streamView.onCheckIsTextEditor()) return;
            if (automatic && !canAutoShowKeyboard()) {
                if (!softwareKeyboardVisible) {
                    streamView.setTextInputEnabled(false);
                    if (grabbedInput) enableStreamInputCapture();
                }
                return;
            }
            streamView.requestFocus();
            inputManager.showSoftInput(streamView, automatic ? InputMethodManager.SHOW_IMPLICIT : 0);
        }, 100);
    }

    private boolean usesBottomShortcuts() {
        return !television && UiHelper.isTouchscreenClient(this);
    }

    private void setupBottomShortcuts(LinearLayout input) {
        SharedPreferences prefs = layoutPrefs;
        android.widget.Switch toggle = addStreamSwitch(input, R.string.drawer_shortcuts, StreamLayout.barEnabled(prefs));
        boolean twoRows = prefs.getBoolean(StreamLayout.TWO_ROWS, false);
        usePcKeyboard = prefs.getBoolean(StreamLayout.PC, false);
        android.widget.Switch keyboard = addStreamSwitch(input, R.string.use_pc_keyboard, usePcKeyboard);
        keyboard.setOnCheckedChangeListener((button, enabled) -> {
            usePcKeyboard = enabled;
            prefs.edit().putBoolean(StreamLayout.PC, enabled).apply();
        });
        bottomShortcutBar = findViewById(R.id.bottomShortcutBar);
        bottomShortcutBar.addOnLayoutChangeListener((view, left, top, right, bottom, oldLeft, oldTop, oldRight, oldBottom) -> {
            if (bottom - top != oldBottom - oldTop) updateBottomShortcuts();
        });
        bottomShortcutBar.removeAllViews();
        List<String> actions = keySettings.shortcutOrder();
        int perRow = twoRows ? (actions.size() + 1) / 2 : actions.size();
        for (int first = 0; first < actions.size(); first += perRow) {
            LinearLayout row = new LinearLayout(this);
            bottomShortcutBar.addView(row, LinearLayout.LayoutParams.WRAP_CONTENT, LinearLayout.LayoutParams.WRAP_CONTENT);
            for (int i = first; i < Math.min(first + perRow, actions.size()); i++) {
                addBottomKey(row, actions.get(i), twoRows);
            }
        }
        bottomShortcutsEnabled = toggle.isChecked();
        updateBottomShortcuts();
        toggle.setOnCheckedChangeListener((button, enabled) -> {
            prefs.edit().putBoolean(StreamLayout.BAR, enabled).apply();
            bottomShortcutsEnabled = enabled;
            updateBottomShortcuts();
        });
    }

    private android.widget.Switch addStreamSwitch(LinearLayout page, int label, boolean checked) {
        android.widget.Switch toggle = new android.widget.Switch(this);
        toggle.setText(label);
        toggle.setTextColor(0xFFF4F4F6);
        toggle.setTextSize(15f);
        toggle.setTypeface(android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.NORMAL));
        toggle.setMinHeight(dpToPixels(48));
        toggle.setChecked(checked);
        toggle.setShowText(false);
        toggle.setThumbDrawable(new android.graphics.drawable.ColorDrawable(android.graphics.Color.TRANSPARENT));
        toggle.setTrackDrawable(new android.graphics.drawable.ColorDrawable(android.graphics.Color.TRANSPARENT));
        toggle.setCompoundDrawablesRelativeWithIntrinsicBounds(0, 0, R.drawable.bg_ios_capsule_switch, 0);
        toggle.setCompoundDrawablePadding(dpToPixels(12));
        toggle.setFocusable(true);
        toggle.setFocusableInTouchMode(false);
        toggle.setBackgroundResource(R.drawable.bg_stream_action);
        toggle.setPaddingRelative(dpToPixels(14), dpToPixels(8), dpToPixels(14), dpToPixels(8));
        com.limelight.utils.FluidMotion.installPressSpring(toggle, 0.985f);
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
        lp.bottomMargin = dpToPixels(7);
        page.addView(toggle, lp);
        return toggle;
    }

    private SharedPreferences layoutPrefs;
    private LinearLayout bottomShortcutBar;
    private boolean usePcKeyboard;
    private com.limelight.piulink.PcKeyboardView pcKeyboard;

    private boolean pcKeyboardVisible() {
        return pcKeyboard != null && pcKeyboard.getVisibility() == View.VISIBLE;
    }

    private void hidePcKeyboard() {
        if (!pcKeyboardVisible()) return;
        pcKeyboard.clearModifiers();
        pcKeyboard.setVisibility(View.GONE);
        updateSoftwareKeyboardState();
        if (activityResumed && grabbedInput && !softwareKeyboardVisible) enableStreamInputCapture();
    }

    private void showPcKeyboard() {
        if (pcKeyboard == null) {
            pcKeyboard = (com.limelight.piulink.PcKeyboardView) ((android.view.ViewStub) findViewById(R.id.pcKeyboardStub)).inflate();
            pcKeyboard.bind(this::sendTouchChord, this::hidePcKeyboard);
        }
        streamView.setTextInputEnabled(false);
        ((InputMethodManager) getSystemService(INPUT_METHOD_SERVICE)).hideSoftInputFromWindow(streamView.getWindowToken(), 0);
        inputCaptureProvider.disableCapture();
        sizePcKeyboard(getWindow().getDecorView().getWidth());
        pcKeyboard.setVisibility(View.VISIBLE);
        pcKeyboard.post(this::updateSoftwareKeyboardState);
    }

    private boolean bottomShortcutsEnabled;

    private void updateBottomShortcuts() {
        if (bottomShortcutBar != null) {
            boolean visible = bottomShortcutsEnabled && !isHidingOverlays &&
                    !(layoutPrefs.getBoolean(StreamLayout.HIDE_BAR, false) && (softwareKeyboardVisible || pcKeyboardVisible()));
            bottomShortcutBar.setVisibility(visible ? View.VISIBLE : View.GONE);
            if (micBadge != null && !prefConfig.onscreenController) {
                android.widget.FrameLayout.LayoutParams badge = (android.widget.FrameLayout.LayoutParams) micBadge.getLayoutParams();
                int margin = dpToPixels(12) + (visible ? bottomShortcutBar.getHeight() + dpToPixels(StreamLayout.BAR_BOTTOM.read(layoutPrefs)) : 0);
                if (badge.bottomMargin != margin) {
                    badge.bottomMargin = margin;
                    micBadge.setLayoutParams(badge);
                }
            }
        }
    }

    private void addBottomKey(LinearLayout keys, String action, boolean twoRows) {
        android.widget.Button key = new android.widget.Button(this);
        key.setAllCaps(false);
        ShortcutChord configured = keySettings.chord(action);
        String full = com.limelight.piulink.KeyboardCustomization.label(configured);
        String label = full.replace("ESCAPE", "Esc").replace("TAB", "Tab");
        key.setText(label);
        key.setContentDescription(full);
        key.setTextSize((twoRows ? StreamLayout.DOUBLE_FONT : StreamLayout.BAR_FONT).read(layoutPrefs));
        key.setTypeface(android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.NORMAL));
        key.setLetterSpacing(0f);
        key.setTextColor(android.graphics.Color.WHITE);
        key.setSingleLine(true);
        key.setMinWidth(0);
        key.setMinimumWidth(0);
        key.setPadding(dpToPixels(3), 0, dpToPixels(3), 0);
        key.setFocusable(false);
        key.setBackgroundTintList(null);
        key.setBackgroundResource(R.drawable.bg_bottom_shortcut_key);
        key.setOnClickListener(v -> sendTouchChord(configured.getKeyCode(), configured.getModifiers()));
        float naturalText = key.getPaint().measureText(label);
        int width = Math.max(dpToPixels(30), (int) Math.ceil(naturalText) + dpToPixels(10));
        // Distribute any width deficit across the keys in proportion to their labels.
        LinearLayout.LayoutParams size = new LinearLayout.LayoutParams(width, dpToPixels((twoRows ? StreamLayout.DOUBLE_HEIGHT : StreamLayout.SINGLE_HEIGHT).read(layoutPrefs)), width);
        int margin = dpToPixels(StreamLayout.BAR_GAP.read(layoutPrefs));
        size.setMargins(margin, margin, margin, margin);
        key.addOnLayoutChangeListener((v, l, t, r, b, ol, ot, or, ob) -> {
            float available = Math.max(1, r - l - key.getPaddingLeft() - key.getPaddingRight());
            float scale = Math.min(1f, available / Math.max(naturalText, 1f));
            if (key.getTextScaleX() != scale) key.setTextScaleX(scale);
        });
        keys.addView(key, size);
    }


    private void sendTouchChord(int keyCode, byte modifiers) {
        if (!canSendRemoteText() || keyboardTranslator == null) return;
        short translated = keyboardTranslator.translate(keyCode, -1);
        if (translated == 0 || forwardedKeys.isPressed(translated)) return;
        sendShortcutModifiers(BOTTOM_KEYS, modifiers, true);
        sendTranslatedShortcutKey(BOTTOM_KEYS, keyCode, KeyboardPacket.KEY_DOWN);
        sendTranslatedShortcutKey(BOTTOM_KEYS, keyCode, KeyboardPacket.KEY_UP);
        sendShortcutModifiers(BOTTOM_KEYS, modifiers, false);
    }

    private void setupSoftwareKeyboardTracking() {
        getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_NOTHING |
                WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_HIDDEN);
        keyboardLayoutRoot = getWindow().getDecorView();
        keyboardLayoutListener = this::updateSoftwareKeyboardState;
        keyboardLayoutRoot.getViewTreeObserver()
                .addOnGlobalLayoutListener(keyboardLayoutListener);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            streamView.setOnApplyWindowInsetsListener((view, insets) -> {
                view.post(this::updateSoftwareKeyboardState);
                return view.onApplyWindowInsets(insets);
            });
        }
    }

    private void updateSoftwareKeyboardState() {
        if (keyboardLayoutRoot == null || streamView == null || keyboardLayoutRoot.getHeight() == 0) {
            return;
        }

        Rect visibleFrame = new Rect();
        keyboardLayoutRoot.getWindowVisibleDisplayFrame(visibleFrame);
        int obscuredHeight = keyboardLayoutRoot.getHeight() - visibleFrame.bottom;
        boolean nowVisible = obscuredHeight > keyboardLayoutRoot.getHeight() * 0.18f;
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            android.view.WindowInsets insets = keyboardLayoutRoot.getRootWindowInsets();
            if (insets != null) {
                int ime = android.view.WindowInsets.Type.ime();
                nowVisible = insets.isVisible(ime);
                int inset = insets.getInsets(ime).bottom;
                if (nowVisible && inset > 0) {
                    int[] location = new int[2];
                    keyboardLayoutRoot.getLocationOnScreen(location);
                    visibleFrame.bottom = Math.min(visibleFrame.bottom, location[1] + keyboardLayoutRoot.getHeight() - inset);
                }
            }
        }
        boolean changed = nowVisible != softwareKeyboardVisible;
        softwareKeyboardVisible = nowVisible;
        View parent = (View)streamView.getParent();
        int[] origin = new int[2];
        parent.getLocationOnScreen(origin);
        int left = -streamView.getLeft(), top = -streamView.getTop();
        int bottom = parent.getHeight() + top;
        if (nowVisible) {
            bottom = Math.min(bottom, visibleFrame.bottom - origin[1] + top);
        }
        int keyboardHeight = nowVisible ? Math.max(0, origin[1] + parent.getHeight() - visibleFrame.bottom) : 0;
        if (pcKeyboardVisible()) {
            keyboardHeight = Math.max(keyboardHeight, pcKeyboard.getHeight());
            bottom = Math.min(bottom, parent.getHeight() + top - keyboardHeight);
        }
        if (bottomShortcutBar != null) {
            bottomShortcutBar.setTranslationY(-keyboardHeight);
            updateBottomShortcuts();
        }
        viewport.layout(streamView.getWidth(), streamView.getHeight(), left, top,
                parent.getWidth() + left, bottom, nowVisible || pcKeyboardVisible());
        applyViewport();
        if (!changed) return;
        if (!nowVisible) {
            streamView.setTextInputEnabled(false);
            if (grabbedInput) {
                streamView.postDelayed(() -> {
                    if (grabbedInput && !softwareKeyboardVisible && !pcKeyboardVisible() && activityResumed && !leavingStream) enableStreamInputCapture();
                }, 150);
            }
        }
        getWindow().getDecorView().post(this::applyResponsiveStreamOverlayLayout);
    }

    private void sizePcKeyboard(int width) {
        if (pcKeyboard == null || width <= 0) return;
        FrameLayout.LayoutParams params = (FrameLayout.LayoutParams) pcKeyboard.getLayoutParams();
        int desired = width * StreamLayout.KB_WIDTH.read(layoutPrefs) / 100;
        if (params.width != desired) {
            params.gravity = android.view.Gravity.BOTTOM | android.view.Gravity.CENTER_HORIZONTAL;
            params.width = desired;
            pcKeyboard.setLayoutParams(params);
        }
    }

    private void sizeEdgeControl(View view, int width, int height, int y, int inset, boolean right, int windowHeight) {
        FrameLayout.LayoutParams params = (FrameLayout.LayoutParams) view.getLayoutParams();
        params.width = dpToPixels(width);
        params.height = dpToPixels(height);
        params.gravity = android.view.Gravity.TOP | (right ? android.view.Gravity.END : android.view.Gravity.LEFT);
        params.topMargin = Math.max(0, windowHeight - params.height) * y / 100;
        if (right) params.setMarginEnd(dpToPixels(inset));
        else params.leftMargin = dpToPixels(inset);
        view.setLayoutParams(params);
    }

    private void applyTouchLayout(int width, int height) {
        if (bottomShortcutBar == null) return;
        sizePcKeyboard(width);
        FrameLayout.LayoutParams bar = (FrameLayout.LayoutParams) bottomShortcutBar.getLayoutParams();
        int margin = dpToPixels(4) + (width - dpToPixels(8)) * (100 - StreamLayout.BAR_WIDTH.read(layoutPrefs)) / 200;
        bar.leftMargin = bar.rightMargin = margin;
        bar.bottomMargin = dpToPixels(StreamLayout.BAR_BOTTOM.read(layoutPrefs));
        bottomShortcutBar.setLayoutParams(bar);
        sizeEdgeControl(streamMenuHandle, StreamLayout.LEFT_WIDTH.read(layoutPrefs), StreamLayout.LEFT_HEIGHT.read(layoutPrefs),
                StreamLayout.LEFT_Y.read(layoutPrefs), StreamLayout.LEFT_INSET.read(layoutPrefs), false, height);
        LinearLayout dock = findViewById(R.id.streamQuickDock);
        if (dock == null) return;
        int buttonHeight = StreamLayout.RIGHT_HEIGHT.read(layoutPrefs);
        int buttonWidth = StreamLayout.RIGHT_WIDTH.read(layoutPrefs);
        sizeEdgeControl(dock, buttonWidth, buttonHeight, StreamLayout.RIGHT_Y.read(layoutPrefs),
                StreamLayout.RIGHT_INSET.read(layoutPrefs), true, height);
        View keyboard = findViewById(R.id.quickStreamKeyboard);
        keyboard.setLayoutParams(new LinearLayout.LayoutParams(-1, dpToPixels(buttonHeight)));
        int padding = dpToPixels(Math.min(buttonHeight, buttonWidth) / 4);
        keyboard.setPadding(padding, padding, padding, padding);
    }

    private void applyResponsiveStreamOverlayLayout() {
        if (streamMenuPanel == null || shortcutRail == null) return;
        View decor = getWindow().getDecorView();
        int windowWidth = decor.getWidth();
        int windowHeight = decor.getHeight();
        if (windowWidth <= 0 || windowHeight <= 0) return;
        applyTouchLayout(windowWidth, windowHeight);

        if (performanceOverlayView != null) {
            // Anchor to the window, not the video frame. A wide, content-height
            // panel keeps the compact rows readable on phones and tablets.
            FrameLayout.LayoutParams statsParams = (FrameLayout.LayoutParams)
                    performanceOverlayView.getLayoutParams();
            statsParams.gravity = android.view.Gravity.TOP | android.view.Gravity.LEFT;
            statsParams.leftMargin = dpToPixels(12);
            statsParams.topMargin = dpToPixels(12);
            statsParams.width = Math.max(dpToPixels(240), windowWidth - dpToPixels(24));
            statsParams.height = FrameLayout.LayoutParams.WRAP_CONTENT;
            performanceOverlayView.setLayoutParams(statsParams);
        }

        int leftWidth = Math.min(windowWidth, clampPixels(Math.round(windowWidth * 0.34f),
                dpToPixels(296), dpToPixels(388)));
        int rightWidth = clampPixels(Math.round(windowWidth * 0.18f),
                dpToPixels(150), dpToPixels(210));
        int verticalMargin = clampPixels(Math.round(windowHeight * 0.02f),
                dpToPixels(6), dpToPixels(24));

        FrameLayout.LayoutParams leftParams = (FrameLayout.LayoutParams)
                streamMenuPanel.getLayoutParams();
        leftParams.width = leftWidth;
        leftParams.topMargin = verticalMargin;
        leftParams.bottomMargin = verticalMargin;
        streamMenuPanel.setLayoutParams(leftParams);

        FrameLayout.LayoutParams rightParams = (FrameLayout.LayoutParams)
                shortcutRail.getLayoutParams();
        rightParams.width = rightWidth;
        rightParams.topMargin = verticalMargin;
        rightParams.bottomMargin = verticalMargin;
        shortcutRail.setLayoutParams(rightParams);

        int leftInset = clampPixels(Math.round(leftWidth * 0.055f),
                dpToPixels(10), dpToPixels(20));
        streamMenuPanel.setPadding(leftInset, dpToPixels(12), leftInset, dpToPixels(8));
        int rightInset = clampPixels(Math.round(rightWidth * 0.05f),
                dpToPixels(6), dpToPixels(12));
        shortcutRail.setPadding(rightInset, dpToPixels(10), rightInset, dpToPixels(8));

        float density = getResources().getDisplayMetrics().density;

        int availableRightHeight = windowHeight - verticalMargin * 2 - dpToPixels(18);
        int childCount = Math.max(1, shortcutRailItems.getChildCount());
        int rowCount = 1 + Math.max(0, (childCount - 1 + 1) / 2);
        int rightItemHeight = clampPixels(
                availableRightHeight / Math.max(1, rowCount) - dpToPixels(6),
                dpToPixels(44), dpToPixels(50));
        float rightWidthDp = rightWidth / density;
        for (int i = 0; i < shortcutRailItems.getChildCount(); i++) {
            View child = shortcutRailItems.getChildAt(i);
            ViewGroup.LayoutParams params = child.getLayoutParams();
            params.height = rightItemHeight;
            child.setLayoutParams(params);
            if (child instanceof TextView) ((TextView) child).setTextSize(rightWidthDp < 175 ? 11f : 13f);
        }
    }

    private static int clampPixels(int value, int minimum, int maximum) {
        return Math.max(minimum, Math.min(maximum, value));
    }

    private void stopBackgroundStreamService() {
        backgroundSession = null;
        stopService(new Intent(this, com.limelight.piulink.BackgroundStreamService.class));
    }

    private void startBackgroundStreamService() {
        if (backgroundSession != null || leavingStream) return;
        backgroundSession = java.util.UUID.randomUUID().toString();
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
                checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS) !=
                        PackageManager.PERMISSION_GRANTED) {
            requestPermissions(new String[] { android.Manifest.permission.POST_NOTIFICATIONS }, 48012);
        }
        SharedPreferences preferences = android.preference.PreferenceManager
                .getDefaultSharedPreferences(this);
        int minutes;
        try { minutes = Integer.parseInt(preferences.getString("list_background_timeout", "15")); }
        catch (NumberFormatException exception) { minutes = 15; }
        Intent service = new Intent(this, com.limelight.piulink.BackgroundStreamService.class)
                .putExtra(com.limelight.piulink.BackgroundStreamService.EXTRA_SESSION, backgroundSession)
                .putExtra(com.limelight.piulink.BackgroundStreamService.EXTRA_TIMEOUT_MINUTES,
                        minutes);
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) startForegroundService(service);
            else startService(service);
        } catch (IllegalStateException | SecurityException unavailable) {
            backgroundSession = null;
            Toast.makeText(this, R.string.background_stream_unavailable, Toast.LENGTH_SHORT).show();
        }
    }

    private void onLiveCaptureChanged(int width, int height) {
        if (width > 0 && height > 0) {
            lastCaptureWidth = width;
            lastCaptureHeight = height;
            float fit = Math.min(prefConfig.width / (float)width, prefConfig.height / (float)height);
            captureFractionX = width * fit / prefConfig.width;
            captureFractionY = height * fit / prefConfig.height;
        }
        viewport.captureChanged();
        applyViewport();
        if (inputHints != null) inputHints.resetViewportPoll();
    }

    @Override
    public void onFirstVideoFrameRendered() {
        runOnUiThread(() -> {
            firstVideoFrameRendered = true;
            if (spinner != null) {
                spinner.dismiss();
                spinner = null;
            }
        });
    }

    @Override
    public void onVideoSizeRendered(int width, int height) {
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed() || width <= 0 || height <= 0 ||
                    (prefConfig.width == width && prefConfig.height == height)) return;
            prefConfig.width = width;
            prefConfig.height = height;
            if (prefConfig.stretchVideo) streamView.getHolder().setFixedSize(width, height);
            else {
                streamView.getHolder().setSizeFromLayout();
                streamView.setDesiredAspectRatio(width / (double)height);
            }
            onLiveCaptureChanged(lastCaptureWidth, lastCaptureHeight);
            scheduleInviteBitrateRestore();
        });
    }

    private void animatePointerPan(boolean local) {
        if (streamView.getTranslationX() == viewport.x && streamView.getTranslationY() == viewport.y) return;
        panResponseMs = local ? 24f : 70f;
        if (panFrameTime == 0) {
            panFrameTime = System.nanoTime();
            streamView.postOnAnimation(panFrame);
        }
    }

    private void updatePointerTracking() {
        if (inputHints != null && UiHelper.isTouchscreenClient(this)) inputHints.trackViewport(softwareKeyboardVisible,
                viewport.isZoomed() || (touchCursorAck && !touchPointerKnown));
    }

    private void drawTouchPointer() {
        if (touchCursor == null || !touchCursorActive || !touchPointerKnown) return;
        touchCursor.setX(streamView.getX() + streamView.getWidth() * streamView.getScaleX() * touchPointerX);
        touchCursor.setY(streamView.getY() + streamView.getHeight() * streamView.getScaleY() * touchPointerY);
        touchCursor.setVisibility(View.VISIBLE);
    }

    private void hideTouchPointer() {
        touchCursorActive = false;
        touchPointerKnown = false;
        if (touchCursor != null) touchCursor.setVisibility(View.GONE);
    }

    private void moveTouchPointer(int dx, int dy) {
        if (!touchCursorAck) {
            int width = streamView.getWidth();
            int height = streamView.getHeight();
            boolean asPosition = prefConfig.absoluteMouseMode && width > 0 && height > 0;
            viewportRelative(dx, dy, asPosition);
            if (asPosition) {
                conn.sendMouseMoveAsMousePosition((short)dx, (short)dy, (short)width, (short)height);
            } else {
                conn.sendMouseMove((short)dx, (short)dy);
            }
            return;
        }
        if (!touchCursorActive) { touchCursorActive = true; inputCaptureProvider.hideCursor(); }
        if (!touchPointerKnown) { touchPointerX = touchPointerY = .5f; touchPointerKnown = true; updatePointerTracking(); }
        touchPointerX = Math.max((1f-captureFractionX)/2, Math.min((1f+captureFractionX)/2, touchPointerX + dx/(float)REFERENCE_HORIZ_RES));
        touchPointerY = Math.max((1f-captureFractionY)/2, Math.min((1f+captureFractionY)/2, touchPointerY + dy/(float)REFERENCE_VERT_RES));
        drawTouchPointer();
        conn.sendMousePosition((short)Math.round(touchPointerX * 32766), (short)Math.round(touchPointerY * 32766), (short)32767, (short)32767);
        if (viewport.isZoomed() && !pinching && !softwareKeyboardVisible) {
            lastLocalViewportMotion = android.os.SystemClock.uptimeMillis();
            viewport.position(touchPointerX, touchPointerY, false);
            animatePointerPan(true);
        }
    }

    private void viewportRelative(int dx, int dy, boolean relativeToView) {
        if (!viewport.isZoomed() || softwareKeyboardVisible || pinching) return;
        int width = relativeToView ? streamView.getWidth() : prefConfig.width;
        int height = relativeToView ? streamView.getHeight() : prefConfig.height;
        if (width > 0 && height > 0 && viewport.movePointer(dx / (float)width, dy / (float)height)) {
            lastLocalViewportMotion = android.os.SystemClock.uptimeMillis();
            animatePointerPan(true);
        }
    }

    private void viewportAbsolute(int x, int y) {
        if (!viewport.isZoomed() || softwareKeyboardVisible || pinching || streamView.getWidth() == 0 || streamView.getHeight() == 0) return;
        viewport.position(x / (float)streamView.getWidth(), y / (float)streamView.getHeight(), false);
        lastLocalViewportMotion = android.os.SystemClock.uptimeMillis();
        animatePointerPan(true);
    }

    private void applyViewport() {
        if (panFrameTime != 0) {
            streamView.removeCallbacks(panFrame);
            panFrameTime = 0;
        }
        streamView.setPivotX(0f);
        streamView.setPivotY(0f);
        streamView.setScaleX(viewport.scale);
        streamView.setScaleY(viewport.scale);
        streamView.setTranslationX(viewport.x);
        streamView.setTranslationY(viewport.y);
        drawTouchPointer();
        if (inputHints != null) updatePointerTracking();
    }

    private void initializeTouchContexts() {
        for (int i = 0; i < touchContextMap.length; i++) {
            touchContextMap[i] = prefConfig.touchscreenTrackpad
                    ? new RelativeTouchContext(conn, i, REFERENCE_HORIZ_RES, REFERENCE_VERT_RES,
                            streamView, prefConfig, this::onRemoteTap, this::moveTouchPointer)
                    : new AbsoluteTouchContext(conn, i, streamView, this::onRemoteTap, this::viewportAbsolute);
        }
    }

    private void cancelActiveTouches() {
        for (TouchContext context : touchContextMap) {
            if (context == null) continue;
            context.cancelTouch();
            context.setPointerCount(0);
        }
        if (inputHints != null) inputHints.cancelTap();
    }

    private boolean handlePinch(View view, MotionEvent e) {
        int action = e.getActionMasked();
        if (action == MotionEvent.ACTION_DOWN) pendingPinch = pinching = false;
        if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) {
            boolean consumed = pinching || (!prefConfig.touchscreenTrackpad && pendingPinch);
            pendingPinch = pinching = false;
            return consumed;
        }
        if (action == MotionEvent.ACTION_POINTER_UP && !pinching && prefConfig.touchscreenTrackpad) {
            pendingPinch = false;
            return false;
        }
        if (action == MotionEvent.ACTION_POINTER_UP && pinching && e.getPointerCount() == 3) {
            int upIdx = e.getActionIndex();
            int i0 = upIdx == 0 ? 1 : 0;
            int i1 = upIdx <= 1 ? 2 : 1;
            if (e.getToolType(i0) == MotionEvent.TOOL_TYPE_FINGER &&
                    e.getToolType(i1) == MotionEvent.TOOL_TYPE_FINGER) {
                float r = view == streamView ? viewport.scale : 1f;
                float ox = view == streamView ? viewport.x : view.getX() - streamView.getLeft();
                float oy = view == streamView ? viewport.y : view.getY() - streamView.getTop();
                pinchSpan = (float)Math.hypot(e.getX(i1) - e.getX(i0), e.getY(i1) - e.getY(i0)) * r;
                pinchMidX = (e.getX(i0) + e.getX(i1)) * 0.5f * r + ox;
                pinchMidY = (e.getY(i0) + e.getY(i1)) * 0.5f * r + oy;
            }
            return true;
        }
        if (e.getPointerCount() > 2) {
            pendingPinch = false;
            if (!pinching) return false;
        }
        if (e.getPointerCount() != 2 || e.getToolType(0) != MotionEvent.TOOL_TYPE_FINGER ||
                e.getToolType(1) != MotionEvent.TOOL_TYPE_FINGER) {
            return pinching || (!prefConfig.touchscreenTrackpad && pendingPinch);
        }

        float ratio = view == streamView ? viewport.scale : 1f;
        float offsetX = view == streamView ? viewport.x : view.getX() - streamView.getLeft();
        float offsetY = view == streamView ? viewport.y : view.getY() - streamView.getTop();
        float span = (float)Math.hypot(e.getX(1) - e.getX(0), e.getY(1) - e.getY(0)) * ratio;
        float mx = (e.getX(0) + e.getX(1)) * 0.5f * ratio + offsetX;
        float my = (e.getY(0) + e.getY(1)) * 0.5f * ratio + offsetY;
        if (action == MotionEvent.ACTION_POINTER_DOWN) {
            pinchSpan = span;
            pinchMidX = mx;
            pinchMidY = my;
            if (pinching) return true;
            pendingPinch = true;
            if (!prefConfig.touchscreenTrackpad) {
                cancelActiveTouches();
                return true;
            }
            return false;
        } else if (action == MotionEvent.ACTION_MOVE && (pendingPinch || pinching)) {
            if (pendingPinch) {
                float change = Math.abs(span - pinchSpan);
                double travel = Math.hypot(mx - pinchMidX, my - pinchMidY);
                int slop = android.view.ViewConfiguration.get(this).getScaledTouchSlop();
                int kind = MoonBridge.rustPinchClassify(change, travel, slop);
                if (kind == 0) return !prefConfig.touchscreenTrackpad;
                if (kind == 1) {
                    if (prefConfig.touchscreenTrackpad) {
                        pendingPinch = false;
                        return false;
                    }
                    return true;
                }
                if (prefConfig.touchscreenTrackpad) cancelActiveTouches();
                pendingPinch = false;
                pinching = true;
            }
            if (pinchSpan > 0 && span > 0) {
                viewport.pinch(span / pinchSpan, mx, my);
                applyViewport();
            }
            pinchSpan = span;
            pinchMidX = mx;
            pinchMidY = my;
            return true;
        }
        return pinching || (!prefConfig.touchscreenTrackpad && pendingPinch);
    }

    private int dpToPixels(float dp) {
        return Math.round(dp * getResources().getDisplayMetrics().density);
    }

    private void setupShortcutRail() {
        shortcutRail = findViewById(R.id.shortcutRail);
        shortcutRailItems = findViewById(R.id.shortcutRailItems);
        shortcutRailTrigger = findViewById(R.id.shortcutRailHandle);
        View dock = findViewById(R.id.streamQuickDock);
        shortcutRailHandle = dock != null ? dock : shortcutRailTrigger;
        if (dock != null) {
            dock.findViewById(R.id.quickStreamKeyboard).setOnClickListener(v -> {
                if (connected && !leavingStream) toggleKeyboard();
            });
        }

        if (usesBottomShortcuts()) {
            shortcutRail.setVisibility(View.GONE);
            shortcutRailTrigger.setVisibility(View.GONE);
            if (dock != null) dock.setVisibility(View.VISIBLE);
            return;
        }

        java.util.Set<String> migratedActions = ShortcutRailConfiguration
                .migrateLegacyDefaults(prefConfig.shortcutRailActions);
        if (!migratedActions.equals(prefConfig.shortcutRailActions)) {
            prefConfig.shortcutRailActions = migratedActions;
            android.preference.PreferenceManager.getDefaultSharedPreferences(this).edit()
                    .putStringSet("multiselect_shortcut_rail_actions", migratedActions).apply();
        }
        List<String> actions = ShortcutRailConfiguration.orderedSelection(migratedActions);
        if (!prefConfig.shortcutRailEnabled || actions.isEmpty()) {
            shortcutRail.setVisibility(View.GONE);
            shortcutRailHandle.setVisibility(View.GONE);
            return;
        }

        shortcutRailItems.removeAllViews();
        // A pinned overlay keeps focus away from the streamed desktop. The right rail is
        // now intentionally transient, so remove the obsolete persisted pin state.
        android.preference.PreferenceManager.getDefaultSharedPreferences(this).edit()
                .remove("shortcut_rail_pinned").apply();
        for (String action : actions) {
            TextView button = addShortcutRailButton(
                    getShortcutRailGlyph(action),
                    getShortcutRailDescription(action),
                    ShortcutRailConfiguration.KEYBOARD.equals(action)
                            ? view -> {
                                view.performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY);
                                toggleKeyboard();
                                setShortcutRailOpen(false, true);
                            }
                            : null,
                    false);
            ShortcutChord custom = keySettings.chord(action), original = ShortcutChord.forAction(action);
            if (custom != null && (custom.getKeyCode() != original.getKeyCode() || custom.getModifiers() != original.getModifiers())) {
                String label = com.limelight.piulink.KeyboardCustomization.label(custom);
                button.setText(label);
                button.setContentDescription(label);
            }
            if (!ShortcutRailConfiguration.KEYBOARD.equals(action)) {
                button.setOnClickListener(view -> {
                    view.performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY);
                    beginShortcutRailChord(action);
                    view.postDelayed(() -> {
                        releaseShortcutRailChord(action);
                        setShortcutRailOpen(false, true);
                        streamView.requestFocus();
                    }, 80);
                });
                button.setOnKeyListener((view, keyCode, event) -> {
                    if (isRemoteDpadEvent(event) && keyCode == KeyEvent.KEYCODE_DPAD_LEFT &&
                            event.getAction() == KeyEvent.ACTION_DOWN) {
                        releaseActiveShortcutRailChord();
                        setShortcutRailOpen(false, true);
                        streamView.requestFocus();
                        return true;
                    }
                    if (keyCode != KeyEvent.KEYCODE_DPAD_CENTER &&
                            keyCode != KeyEvent.KEYCODE_ENTER &&
                            keyCode != KeyEvent.KEYCODE_NUMPAD_ENTER) {
                        return false;
                    }
                    if (event.getAction() == KeyEvent.ACTION_DOWN) {
                        if (event.getRepeatCount() == 0) {
                            view.performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY);
                            beginShortcutRailChord(action);
                            view.setPressed(true);
                        }
                        return true;
                    }
                    if (event.getAction() == KeyEvent.ACTION_UP) {
                        releaseShortcutRailChord(action);
                        view.setPressed(false);
                        setShortcutRailOpen(false, true);
                        streamView.requestFocus();
                        return true;
                    }
                    return false;
                });
            }
        }

        // The rail replaces vendor-reserved three-finger gestures. Keep it open when a
        // stream starts so Task view and Show desktop are immediately discoverable.
        shortcutRailOpen = false;
        shortcutRail.setVisibility(View.GONE);
        shortcutRailHandle.setVisibility(View.VISIBLE);
        shortcutRailTrigger.setOnClickListener(view -> {
            setShortcutRailOpen(!shortcutRailOpen, true);
            if (shortcutRailOpen) {
                focusFirstShortcutRailButton();
            }
            else {
                streamView.requestFocus();
            }
        });
    }

    // Keep the Game activity preference file so existing per-host choices survive upgrades.
    static boolean autoMicEnabled(Context context, String hostId) {
        return hostId != null && context.getSharedPreferences(Game.class.getName(), MODE_PRIVATE)
                .getBoolean("auto_microphone:" + hostId, false);
    }

    static void setAutoMicrophone(Context context, String hostId, boolean enabled) {
        if (hostId != null) context.getSharedPreferences(Game.class.getName(), MODE_PRIVATE).edit()
                .putBoolean("auto_microphone:" + hostId, enabled).apply();
    }

    private void clickMicrophone() {
        if (remoteMic != null || micPermissionPending) demandMuted = true;
        else if (hostUsingMicrophone) {
            demandCapture = true;
        }
        toggleRemoteMicrophone();
    }

    private void toggleRemoteMicrophone() {
        if (remoteMic != null || micPermissionPending) {
            stopRemoteMicrophone();
            return;
        }
        if (!hostMicAvailable()) {
            showMicMessage(R.string.mic_host_unavailable);
            return;
        }
        if (!connected || !activityResumed || leavingStream || serverCert == null ||
                getIntent().getStringExtra(EXTRA_DISPLAY_PREPARATION) == null) {
            showMicMessage(R.string.mic_session_required);
            return;
        }
        if (!microphoneStatusChecked) {
            showMicMessage(R.string.mic_checking_host);
            return;
        }
        boolean hasMicPermission = checkCallingOrSelfPermission(android.Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED;
        if (hasMicPermission && !hasWindowFocus()) {
            showMicMessage(R.string.mic_session_required);
            return;
        }
        micMessage = null;
        micPermissionPending = true;
        if (!hasMicPermission) {
            updateMicControls();
            updatePipAutoEnter();
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
                requestPermissions(new String[] { android.Manifest.permission.RECORD_AUDIO }, REQUEST_REMOTE_MIC);
            } else {
                micPermissionPending = false;
                showMicMessage(R.string.mic_permission);
            }
            return;
        }
        micPermissionGranted = true;
        startGrantedMicrophone();
    }

    @Override
    public void onRequestPermissionsResult(int code, String[] permissions, int[] grants) {
        super.onRequestPermissionsResult(code, permissions, grants);
        if (code != REQUEST_REMOTE_MIC || !micPermissionPending) return;
        if (grants.length > 0 && grants[0] == PackageManager.PERMISSION_GRANTED) {
            micPermissionGranted = true;
            startGrantedMicrophone();
        } else {
            demandMuted = true;
            stopRemoteMicrophone();
            updatePipAutoEnter();
            showMicMessage(R.string.mic_permission);
            if (grants.length > 0 && !shouldShowRequestPermissionRationale(android.Manifest.permission.RECORD_AUDIO)) {
                com.limelight.utils.ReminderPreferences.offerAction(this, R.string.reminder_microphone,
                        R.string.reminder_microphone, R.string.mic_permission, R.string.mic_settings, () -> startActivity(new Intent(
                                android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                                android.net.Uri.fromParts("package", getPackageName(), null))));
            }
        }
    }

    private void startGrantedMicrophone() {
        if (!micPermissionPending || !micPermissionGranted || !activityResumed || !hasWindowFocus() ||
                !hostMicAvailable()) return;
        micPermissionPending = micPermissionGranted = false;
        updatePipAutoEnter();
        if (!connected || leavingStream || isFinishing() || inPictureInPicture()) {
            updateMicControls();
            return;
        }
        String micHost = getIntent().getStringExtra(EXTRA_HOST);
        int micPort = com.limelight.piulink.access.DeviceAccessFlow.companionPort(this, getIntent().getStringExtra(EXTRA_PC_UUID), micHost);
        remoteMic = new RemoteMicrophone(this, micHost, micPort,
                getIntent().getStringExtra(EXTRA_DISPLAY_PREPARATION), serverCert, prefConfig.requestedMicrophoneBackend, new RemoteMicrophone.Listener() {
            public void onReady(RemoteMicrophone source, String device, String backend) {
                runOnUiThread(() -> {
                    if (source != remoteMic) return;
                    micDevice = device;
                    micMessage = !"usbip".equals(backend) && !"wasapi".equals(backend) ? getString(R.string.mic_destination, device) :
                            getString(R.string.mic_destination_backend, device, "usbip".equals(backend) ? "USB/IP" : "WASAPI");
                    if (!streamMenuOpen) Toast.makeText(Game.this, micMessage, Toast.LENGTH_LONG).show();
                    updateMicControls();
                });
            }
            public void onStopped(RemoteMicrophone source, int message) {
                runOnUiThread(() -> {
                    if (source != remoteMic) return;
                    if (demandCapture) demandMuted = true;
                    stopRemoteMicrophone();
                    showMicMessage(message);
                });
            }
        });
        updateMicControls();
        remoteMic.start();
    }

    private void stopRemoteMicrophone() {
        demandCapture = false;
        micPermissionPending = micPermissionGranted = false;
        RemoteMicrophone current = remoteMic;
        remoteMic = null;
        if (current != null) current.stop();
        micDevice = micMessage = null;
        updateMicControls();
    }

    private void showMicMessage(int message) {
        micMessage = getString(message);
        updateMicControls();
        if (!streamMenuOpen) Toast.makeText(this, message, Toast.LENGTH_LONG).show();
    }

    private boolean hostMicAvailable() {
        return prefConfig.requestedMicrophoneBackend == null
                ? !Boolean.FALSE.equals(hostMicrophoneSupported) : Boolean.TRUE.equals(hostMicrophoneSupported);
    }

    private void updateMicControls() {
        if (micButton == null) return;
        int label = micPermissionPending ? R.string.mic_wait_permission : remoteMic == null ? R.string.mic_enable
                : micDevice == null ? R.string.mic_connecting : R.string.mic_mute;
        if (micButton instanceof android.widget.Switch) {
            ((android.widget.Switch)micButton).setChecked(remoteMic != null || micPermissionPending);
        } else micButton.setText(label);
        micButton.setContentDescription(getString(label));
        micButton.setSelected(micDevice != null);
        boolean available = hostMicAvailable();
        micButton.setEnabled(available && connected && microphoneStatusChecked);
        CharSequence detail = !available ? getString(R.string.mic_host_unavailable)
                : connected && !microphoneStatusChecked ? getString(R.string.mic_checking_host) : micMessage;
        micDetail.setText(detail);
        micDetail.setVisibility(detail == null ? View.GONE : View.VISIBLE);
        boolean touch = UiHelper.isTouchscreenClient(this);
        int badgeLabel = remoteMic == null && !micPermissionPending ? R.string.mic_requested
                : micDevice != null ? R.string.lunar_live_mic : label;
        micBadge.setText(touch ? badgeLabel : label);
        micBadge.setContentDescription(getString(touch && hostUsingMicrophone && remoteMic == null ? badgeLabel : label));
        micBadge.setActivated(micDevice != null);
        micBadge.setVisibility((micPermissionPending || remoteMic != null || (hostUsingMicrophone && !demandMuted)) && !streamMenuOpen && !shortcutRailOpen && !isHidingOverlays
                ? View.VISIBLE : View.GONE);
    }

    private void setupStreamMenu() {
        streamMenuPanel = findViewById(R.id.streamMenuPanel);
        streamMenuScroll = findViewById(R.id.streamMenuScroll);
        streamMenuClose = findViewById(R.id.streamMenuClose);
        streamMenuHandle = findViewById(R.id.streamMenuHandle);

        // The panel stays on the physical left while its content follows reading order.
        Locale locale = UiHelper.currentLocale(this);
        streamMenuPanel.setLayoutDirection(android.text.TextUtils.getLayoutDirectionFromLocale(locale));
        setupStreamMenuTabs(findViewById(R.id.streamMenuTabs));

        LinearLayout screen = streamMenuPage(StreamMenuTab.SCREEN);
        streamDisplayContent = findViewById(R.id.streamMenuDisplayContent);
        if (television) {
            TextView display = addStreamMenuButton(screen, R.drawable.ic_computer, R.string.quick_switch_screen,
                    view -> revealStreamMonitors());
            if (UiHelper.isTouchscreenClient(this)) installDisplaySwipe(display);
        }
        if (usesBottomShortcuts()) {
            addStreamMenuButton(screen, R.drawable.ic_computer, R.string.save_desktop_cover, view -> {
                setStreamMenuOpen(false, false);
                com.limelight.piulink.DesktopCover.save(this, getIntent().getStringExtra(EXTRA_PC_UUID), streamView);
            });
        }

        LinearLayout input = streamMenuPage(StreamMenuTab.INPUT);
        localCursorMenuButton = addStreamSwitch(input, R.string.title_checkbox_local_cursor, prefConfig.localCursor);
        localCursorMenuButton.setOnClickListener(v -> setLocalCursorEnabled(!prefConfig.localCursor));
        addStreamMenuButton(input, R.drawable.ic_stream_keyboard, R.string.shortcut_action_keyboard, view -> {
            setStreamMenuOpen(false, false);
            toggleKeyboard();
        });
        addStreamMenuButton(input, R.drawable.ic_stream_keyboard, R.string.stream_send_clipboard, view -> {
            setStreamMenuOpen(false, false);
            sendClipboardTextToHost();
        });
        if (getPackageManager().hasSystemFeature(PackageManager.FEATURE_TOUCHSCREEN)) {
            touchModeMenuButton = addStreamMenuButton(input, R.drawable.ic_settings_touch, R.string.stream_touch_mode,
                    view -> showTouchModeDialog());
            touchpadSpeedMenuButton = addStreamMenuButton(input, R.drawable.ic_stream_cursor, R.string.touchpad_pointer_speed,
                    view -> showTouchpadSpeedDialog());
            refreshTouchModeLabel();
        }
        if (usesBottomShortcuts()) {
            SharedPreferences settings = android.preference.PreferenceManager.getDefaultSharedPreferences(this);
            addStreamSwitch(input, R.string.auto_input_title, prefConfig.autoTextKeyboard)
                    .setOnCheckedChangeListener((button, enabled) -> {
                        prefConfig.autoTextKeyboard = enabled;
                        settings.edit().putBoolean("checkbox_auto_text_keyboard", enabled).apply();
                    });
            setupBottomShortcuts(input);
        }

        micBadge = findViewById(R.id.remoteMicBadge);
        micDetail = findViewById(R.id.remoteMicDetail);
        if (UiHelper.isTouchscreenClient(this)) {
            FrameLayout.LayoutParams badge = (FrameLayout.LayoutParams) micBadge.getLayoutParams();
            // Keep the microphone off the virtual gamepad's lower-left thumbstick.
            badge.gravity = prefConfig.onscreenController
                    ? android.view.Gravity.TOP | android.view.Gravity.CENTER_HORIZONTAL
                    : android.view.Gravity.BOTTOM | android.view.Gravity.START;
            badge.setMarginStart(prefConfig.onscreenController ? 0 : dpToPixels(12));
            badge.topMargin = dpToPixels(12);
            badge.bottomMargin = dpToPixels(12);
            micBadge.setLayoutParams(badge);
        }
        micBadge.setOnClickListener(view -> {
            selectStreamMenuTab(StreamMenuTab.INPUT, false);
            showStreamMenu();
        });
        micButton = addStreamSwitch(input, R.string.stream_mic_toggle, remoteMic != null);
        micButton.setOnClickListener(v -> { clickMicrophone(); updateMicControls(); });
        input.removeView(micDetail);
        input.addView(micDetail);

        LinearLayout connection = streamMenuPage(StreamMenuTab.CONNECTION);
        performanceMenuButton = addStreamSwitch(connection, R.string.title_enable_perf_overlay, prefConfig.enablePerfOverlay);
        performanceMenuButton.setOnClickListener(v -> setPerformanceOverlayEnabled(!prefConfig.enablePerfOverlay));
        android.widget.Switch warnings = addStreamSwitch(connection, R.string.stream_network_warnings, !prefConfig.disableWarnings);
        warnings.setOnCheckedChangeListener((button, enabled) -> {
            prefConfig.disableWarnings = !enabled;
            layoutPrefs.edit().putBoolean("checkbox_disable_warnings", !enabled).apply();
            updateConnectionWarning();
        });
        String peer = getIntent().getStringExtra(EXTRA_HOST);
        if (NetHelper.isActiveNetworkVpn(this) && com.limelight.computers.DirectInviteTunnel.isEndpoint(peer)) {
            addStreamMenuButton(connection, R.drawable.ic_private_network, R.string.invite_vpn_choice_title,
                    v -> com.limelight.piulink.InviteVpnChoice.chooseInStream(this, () ->
                            Toast.makeText(this, R.string.invite_vpn_next_session, Toast.LENGTH_LONG).show()));
        }
        setupAdvancedStreamSettings(connection);

        LinearLayout session = streamMenuPage(StreamMenuTab.SESSION);
        pipMenuButton = addStreamMenuButton(session, R.drawable.ic_stream_pip, R.string.menu_auto_pip, view ->
                setPipEnabled(!prefConfig.enablePip));
        backgroundDurationMenuButton = addStreamMenuButton(session, R.drawable.ic_stream_clock, R.string.background_stream_duration,
                view -> showBackgroundDurationDialog());
        addStreamMenuButton(session, R.drawable.ic_stream_minimize, R.string.menu_enter_pip, view -> {
            setStreamMenuOpen(false, false);
            enterBackgroundFromMenu();
        });
        streamMenuExit = addStreamMenuButton(findViewById(R.id.streamMenuFooter),
                R.drawable.ic_stream_disconnect, R.string.stream_tab_exit, view -> {
                    setStreamMenuOpen(false, false);
                    if (television) confirmTvLeave();
                    else disconnectFromStreamMenu();
                });
        updateStreamMenuSettingStates();
        selectStreamMenuTab(StreamMenuTab.SCREEN, false);
        streamMenuPanel.setVisibility(View.GONE);
        streamMenuHandle.setVisibility(View.VISIBLE);
        streamMenuHandle.setOnClickListener(view -> setStreamMenuOpen(!streamMenuOpen, true));
        streamMenuClose.setOnClickListener(view -> {
            setStreamMenuOpen(false, true);
            streamView.requestFocus();
        });
    }

    private void setupStreamMenuTabs(LinearLayout tabs) {
        float density = getResources().getDisplayMetrics().density;
        android.graphics.drawable.GradientDrawable track = new android.graphics.drawable.GradientDrawable();
        track.setColor(0xFF141519);
        track.setCornerRadius(999f * density);
        track.setStroke(Math.max(1, Math.round(density)), 0xFF282A31);
        tabs.setBackground(track);
        int pad = dpToPixels(3);
        tabs.setPadding(pad, pad, pad, pad);
        if (tabs.getParent() instanceof View) {
            View scroll = (View) tabs.getParent();
            LinearLayout.LayoutParams slp = (LinearLayout.LayoutParams) scroll.getLayoutParams();
            slp.bottomMargin = dpToPixels(12);
            scroll.setLayoutParams(slp);
        }
        for (StreamMenuTab tab : StreamMenuTab.values()) {
            TextView button = new TextView(this);
            button.setText(tab.label);
            button.setTextSize(13.5f);
            button.setTypeface(android.graphics.Typeface.create("sans-serif-medium", android.graphics.Typeface.NORMAL));
            button.setSingleLine(true);
            button.setGravity(android.view.Gravity.CENTER);
            button.setMinHeight(dpToPixels(38));
            button.setMinWidth(dpToPixels(52));
            button.setPaddingRelative(dpToPixels(10), dpToPixels(4), dpToPixels(10), dpToPixels(4));
            button.setFocusable(true);
            com.limelight.utils.FluidMotion.installPressSpring(button, 0.96f);
            button.setOnClickListener(view -> selectStreamMenuTab(tab, false));
            button.setAccessibilityDelegate(new View.AccessibilityDelegate() {
                @Override
                public void onInitializeAccessibilityNodeInfo(View host,
                        android.view.accessibility.AccessibilityNodeInfo info) {
                    super.onInitializeAccessibilityNodeInfo(host, info);
                    info.setClassName(android.widget.Button.class.getName());
                    info.setCollectionItemInfo(android.view.accessibility.AccessibilityNodeInfo.CollectionItemInfo
                            .obtain(0, 1, tab.ordinal(), 1, false, host.isSelected()));
                }
            });
            streamTabButtons[tab.ordinal()] = button;
            tabs.addView(button, new LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f));
        }
        tabs.setAccessibilityDelegate(new View.AccessibilityDelegate() {
            @Override
            public void onInitializeAccessibilityNodeInfo(View host,
                    android.view.accessibility.AccessibilityNodeInfo info) {
                super.onInitializeAccessibilityNodeInfo(host, info);
                info.setCollectionInfo(android.view.accessibility.AccessibilityNodeInfo.CollectionInfo.obtain(
                        1, streamTabButtons.length, false,
                        android.view.accessibility.AccessibilityNodeInfo.CollectionInfo.SELECTION_MODE_SINGLE));
            }
        });
    }

    private LinearLayout streamMenuPage(StreamMenuTab tab) {
        return streamMenuPanel.findViewById(tab.page);
    }

    private void selectStreamMenuTab(StreamMenuTab selected, boolean focus) {
        boolean changed = selected != selectedStreamTab;
        selectedStreamTab = selected;
        float density = getResources().getDisplayMetrics().density;
        for (StreamMenuTab tab : StreamMenuTab.values()) {
            boolean active = tab == selected;
            TextView button = streamTabButtons[tab.ordinal()];
            button.setSelected(active);
            button.setTextColor(active ? 0xFF121316 : 0xFF989CA8);
            if (active) {
                android.graphics.drawable.GradientDrawable pill = new android.graphics.drawable.GradientDrawable();
                pill.setColor(0xFFF2F3F7);
                pill.setCornerRadius(999f * density);
                button.setBackground(pill);
            } else {
                button.setBackgroundColor(android.graphics.Color.TRANSPARENT);
            }
            streamMenuPage(tab).setVisibility(active ? View.VISIBLE : View.GONE);
        }
        if (changed) streamMenuScroll.scrollTo(0, 0);
        attachStreamDisplayControls();
        if (streamMenuOpen) revealStreamMenuTab(focus);
    }

    private void revealStreamMenuTab(boolean focus) {
        TextView button = streamTabButtons[selectedStreamTab.ordinal()];
        if (focus && button.isShown()) button.requestFocus();
        button.post(() -> {
            if (!streamMenuOpen || !button.isSelected() || !button.isShown()) return;
            button.requestRectangleOnScreen(new Rect(0, 0, button.getWidth(), button.getHeight()), true);
        });
    }

    private void setupAdvancedStreamSettings(LinearLayout page) {
        TextView advanced = addStreamMenuButton(page, R.drawable.ic_settings, R.string.stream_advanced_settings, null);
        streamBitrateButton = addStreamMenuButton(page, R.drawable.ic_stream_stats, R.string.title_seekbar_bitrate,
                view -> showStreamBitrateDialog());
        streamBitrateButton.setVisibility(View.GONE);
        advanced.setOnClickListener(view -> {
            boolean expanded = !view.isSelected();
            view.setSelected(expanded);
            if (Build.VERSION.SDK_INT >= 30)
                view.setStateDescription(getText(expanded ? R.string.stream_advanced_expanded : R.string.stream_advanced_collapsed));
            streamBitrateButton.setVisibility(expanded ? View.VISIBLE : View.GONE);
            if (expanded) refreshStreamBitrateLabel();
        });
    }

    private void showTouchModeDialog() {
        CharSequence[] choices = {getText(R.string.stream_touch_trackpad_choice), getText(R.string.stream_touch_direct_choice)};
        TouchDialog.positionOnStreamLeft(new TouchDialog(this)
                .setTitle(R.string.stream_touch_mode)
                .setSingleChoiceItems(choices, prefConfig.touchscreenTrackpad ? 0 : 1, (dialog, which) -> {
                    setTouchMode(which == 0);
                    dialog.dismiss();
                }).setNegativeButton(android.R.string.cancel, null).show(), this);
    }

    private void setTouchMode(boolean trackpad) {
        if (prefConfig.touchscreenTrackpad == trackpad) return;
        layoutPrefs.edit().putBoolean("checkbox_touchscreen_trackpad", trackpad).apply();
        applyTouchMode(trackpad);
    }

    private void applyTouchMode(boolean trackpad) {
        cancelActiveTouches();
        prefConfig.touchscreenTrackpad = trackpad;
        if (conn != null) initializeTouchContexts();

        pendingPinch = pinching = false;
        hideTouchPointer();
        touchCursorAck = trackpad && cursorVisible;
        if (inputCaptureProvider != null && cursorVisible) {
            if (trackpad) inputCaptureProvider.hideCursor();
            else inputCaptureProvider.showCursor();
        }
        updatePointerTracking();
        refreshTouchModeLabel();
    }

    private void refreshTouchModeLabel() {
        if (touchModeMenuButton == null || touchpadSpeedMenuButton == null) return;
        String title = getString(R.string.stream_touch_mode_value,
                getString(prefConfig.touchscreenTrackpad ? R.string.stream_touch_trackpad : R.string.stream_touch_direct));
        touchModeMenuButton.setText(title);
        touchModeMenuButton.setContentDescription(title);
        touchpadSpeedMenuButton.setVisibility(prefConfig.touchscreenTrackpad ? View.VISIBLE : View.GONE);
    }

    private void installDisplaySwipe(View row) {
        if (Build.VERSION.SDK_INT >= 26) row.setTooltipText(getText(R.string.screen_dock_help));
        row.setOnTouchListener(new View.OnTouchListener() {
            private float startX, startY;
            private boolean moved;
            @Override public boolean onTouch(View v, MotionEvent event) {
                switch (event.getActionMasked()) {
                    case MotionEvent.ACTION_DOWN:
                        startX = event.getRawX(); startY = event.getRawY();
                        moved = false;
                        v.getParent().requestDisallowInterceptTouchEvent(true);
                        v.setPressed(true);
                        return true;
                    case MotionEvent.ACTION_MOVE:
                        if (Math.max(Math.abs(event.getRawX() - startX), Math.abs(event.getRawY() - startY)) >= dpToPixels(24)) {
                            moved = true;
                            v.setPressed(false);
                        }
                        return true;
                    case MotionEvent.ACTION_UP:
                        v.setPressed(false);
                        v.getParent().requestDisallowInterceptTouchEvent(false);
                        float dx = event.getRawX() - startX, dy = event.getRawY() - startY;
                        if (Math.max(Math.abs(dx), Math.abs(dy)) >= dpToPixels(24) && v.hasWindowFocus()) {
                            if (Math.abs(dx) >= Math.abs(dy)) quickSwitchCapture(dx < 0 ? -1 : 1, 0);
                            else quickSwitchCapture(0, dy < 0 ? -1 : 1);
                        } else if (!moved) v.performClick();
                        return true;
                    case MotionEvent.ACTION_CANCEL:
                        v.setPressed(false);
                        v.getParent().requestDisallowInterceptTouchEvent(false);
                        return true;
                    default: return true;
                }
            }
        });
    }

    private void refreshStreamBitrateLabel() {
        if (streamBitrateButton == null) return;
        NvConnection connection = conn;
        boolean available = connected && connection != null && connection.supportsPiuLinkControl();
        String title = getString(R.string.title_seekbar_bitrate);
        if (streamBitrateChangePending) title += " · " + getString(R.string.stream_bitrate_applying);
        else if (manualStreamBitrateKbps > 0)
            title += " · " + getString(R.string.stream_bitrate_value, manualStreamBitrateKbps / 1000f);
        streamBitrateButton.setText(title);
        streamBitrateButton.setContentDescription(title);
        streamBitrateButton.setEnabled(available && !streamBitrateChangePending);
    }

    private void showStreamBitrateDialog() {
        NvConnection connection = conn;
        if (!connected || connection == null || !connection.supportsPiuLinkControl() || streamBitrateChangePending) return;
        android.widget.LinearLayout body = new android.widget.LinearLayout(this);
        body.setOrientation(android.widget.LinearLayout.VERTICAL);
        body.setPadding(dpToPixels(20), dpToPixels(8), dpToPixels(20), dpToPixels(12));
        TextView value = new TextView(this);
        value.setTextColor(ContextCompat.getColor(Game.this, R.color.home_ink));
        value.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        android.widget.SeekBar rate = new android.widget.SeekBar(this);
        rate.setMax(149);
        int current = connection.getAppliedLiveBitrate();
        if (current <= 0) current = manualStreamBitrateKbps > 0 ? manualStreamBitrateKbps : prefConfig.bitrate;
        rate.setProgress(Math.round(current / 1000f) - 1);
        rate.setContentDescription(getText(R.string.title_seekbar_bitrate));
        value.setText(getString(R.string.stream_bitrate_value, (float)(rate.getProgress() + 1)));
        rate.setOnSeekBarChangeListener(new android.widget.SeekBar.OnSeekBarChangeListener() {
            public void onProgressChanged(android.widget.SeekBar bar, int progress, boolean user) {
                value.setText(getString(R.string.stream_bitrate_value, (float)(progress + 1)));
            }
            public void onStartTrackingTouch(android.widget.SeekBar bar) { }
            public void onStopTrackingTouch(android.widget.SeekBar bar) { }
        });
        body.addView(value);
        body.addView(rate);
        TouchDialog.positionOnStreamLeft(new TouchDialog(this)
                .setTitle(R.string.title_seekbar_bitrate).setView(body)
                .setPositiveButton(R.string.stream_bitrate_apply, (dialog, which) ->
                        requestStreamBitrate(connection, (rate.getProgress() + 1) * 1000, false))
                .setNeutralButton(R.string.stream_bitrate_restore, (dialog, which) ->
                        requestStreamBitrate(connection, autoBitrateSession == null ? prefConfig.bitrate
                                : autoBitrateSession.getSelectedKbps(), true))
                .setNegativeButton(android.R.string.cancel, null).show(), this);
    }

    private void requestStreamBitrate(NvConnection connection, int kbps, boolean restore) {
        int target = Math.max(500, Math.min(150_000, kbps));
        if (!connected || conn != connection || streamBitrateChangePending) return;
        if (!connection.setLiveBitrate(target)) {
            Toast.makeText(this, R.string.stream_bitrate_failed, Toast.LENGTH_SHORT).show();
            return;
        }
        streamBitrateChangePending = true;
        refreshStreamBitrateLabel();
        final long started = android.os.SystemClock.elapsedRealtime();
        autoBitrateHandler.postDelayed(new Runnable() {
            @Override public void run() {
                if (!connected || conn != connection || leavingStream || isFinishing() || isDestroyed()) {
                    streamBitrateChangePending = false;
                    refreshStreamBitrateLabel();
                    return;
                }
                int status = MoonBridge.rustStreamBitrateStatus(target, connection.getAppliedLiveBitrate(),
                        android.os.SystemClock.elapsedRealtime() - started);
                if (status == 0) {
                    autoBitrateHandler.postDelayed(this, 200);
                    return;
                }
                streamBitrateChangePending = false;
                if (status > 0) {
                    manualStreamBitrateKbps = restore ? 0 : target;
                    lastRequestedNetworkBitrate = restore && autoBitrateSession != null ? target : 0;
                    LimeLog.info("Sidebar confirmed bitrate " + target + " Kbps");
                    Toast.makeText(Game.this, getString(R.string.stream_bitrate_value, target / 1000f), Toast.LENGTH_SHORT).show();
                } else Toast.makeText(Game.this, R.string.stream_bitrate_failed, Toast.LENGTH_SHORT).show();
                refreshStreamBitrateLabel();
            }
        }, 200);
    }

    private void showStreamMenu() {
        setStreamMenuOpen(true, true);
    }

    private TextView addStreamMenuButton(LinearLayout page, int iconResource, int textResource,
                                         View.OnClickListener clickListener) {
        TextView button = new TextView(this);
        button.setText(textResource);
        android.graphics.drawable.Drawable icon = getDrawable(iconResource).mutate();
        icon.setTint(ContextCompat.getColor(Game.this, R.color.home_device_action));
        button.setCompoundDrawablesRelativeWithIntrinsicBounds(icon, null, null, null);
        button.setCompoundDrawablePadding(dpToPixels(12));
        button.setContentDescription(getString(textResource));
        button.setTextColor(0xFFFFFFFF);
        if (textResource == R.string.stream_tab_exit) {
            int color = ContextCompat.getColor(Game.this, R.color.piulink_danger);
            icon.setTint(color);
            button.setTextColor(color);
        }
        button.setTextSize(16f);
        button.setGravity(android.view.Gravity.START | android.view.Gravity.CENTER_VERTICAL);
        button.setBackgroundResource(television ? R.drawable.bg_tv_rail_button : R.drawable.bg_stream_action);
        button.setClickable(true);
        button.setFocusable(true);
        // In touch mode, a focusable button consumes the first tap to take focus and
        // invokes its click listener only on the second tap. Keep D-pad focus support,
        // but let touchscreen taps activate menu actions immediately.
        button.setFocusableInTouchMode(false);
        button.setDefaultFocusHighlightEnabled(false);
        button.setPaddingRelative(dpToPixels(12), dpToPixels(6), dpToPixels(12), dpToPixels(6));
        button.setOnClickListener(clickListener);
        LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT);
        button.setMinHeight(dpToPixels(48));
        params.bottomMargin = dpToPixels(8);
        page.addView(button, params);
        return button;
    }

    private void attachStreamDisplayControls() {
        if (!streamMenuOpen || selectedStreamTab != StreamMenuTab.SCREEN || streamDisplayAttachment != null) return;
        streamDisplayAttachment = showCaptureControls(streamDisplayContent, 0, 0);
    }

    private void detachStreamDisplayControls() {
        if (streamDisplayAttachment == null) return;
        streamDisplayAttachment.close();
        streamDisplayAttachment = null;
    }

    private void revealStreamMonitors() {
        if (!connected || leavingStream || isHidingOverlays || isFinishing() || isDestroyed()) return;
        selectStreamMenuTab(StreamMenuTab.SCREEN, false);
        setStreamMenuOpen(true, true);
        if (streamDisplayAttachment != null) streamDisplayAttachment.revealMonitors();
    }

    private void quickSwitchCapture(int dx, int dy) {
        showCaptureControls(null, dx, dy);
    }

    private MonitorSelection.StreamDisplayAttachment showCaptureControls(LinearLayout inline, int dx, int dy) {
        if (!connected || leavingStream || isHidingOverlays || isFinishing() || isDestroyed()) return null;
        if (inline == null) {
            setStreamMenuOpen(false, false);
            setShortcutRailOpen(false, false);
        }
        String host = getIntent().getStringExtra(EXTRA_PC_UUID);
        String address = getIntent().getStringExtra(EXTRA_HOST);
        MonitorSelection.StreamSwitch stop = (endApplication, afterStopped) -> {
            if (!connected || isFinishing() || isDestroyed()) return;
            setStreamMenuOpen(false, false);
            displayedFailureDialog = true;
            setInputGrabState(false);
            stopConnection(afterStopped, endApplication, false);
        };
        MonitorSelection.StreamDisplaySelected ready =
                (index, w, h, fps, id, superScreen) -> replacePreparedStream(0, w, h, fps, id, superScreen);
        MonitorSelection.StreamMode mode = new MonitorSelection.StreamMode() {
            public boolean supports(int w, int h, int fps) { return decoderRenderer.supportsLiveMode(w, h, fps); }
            public void applied(int fps) {
                prefConfig.fps = fps;
                decoderRenderer.setLiveFrameRate(fps);
                scheduleInviteBitrateRestore();
                Surface surface = streamView.getHolder().getSurface();
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R && surface.isValid())
                    surface.setFrameRate(fps, Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE);
            }
            @Override
            public void superScreenSwitched(boolean superScreen, int width, int height, int fps) {
                getIntent().putExtra(EXTRA_SUPER_SCREEN, superScreen);
                if (width > 0 && height > 0) {
                    onVideoSizeRendered(width, height);
                    onLiveCaptureChanged(width, height);
                }
                if (fps > 0) applied(fps);
            }
        };
        String profile = MonitorSelection.displayProfile(host, getIntent().getBooleanExtra(EXTRA_SUPER_SCREEN, false));
        String session = getIntent().getStringExtra(EXTRA_DISPLAY_PREPARATION);
        if (inline != null) {
            return MonitorSelection.attachStreamDisplays(this, profile, address, session,
                    this::onLiveCaptureChanged, mode, stop, ready, inline);
        }
        MonitorSelection.quickSwitchStreamDisplay(this, profile, address, session, dx, dy,
                this::onLiveCaptureChanged, mode, stop, ready, this::revealStreamMonitors);
        return null;
    }

    private void showTvReconnect(boolean automatic, int retryMessage) {
        if (leavingStream || streamPageStopped || isFinishing() || isDestroyed()) return;
        AlertDialog dialog = new TouchDialog(this)
                .setTitle(R.string.tv_connection_lost)
                .setMessage(getString(R.string.tv_reconnect_host, getIntent().getStringExtra(EXTRA_PC_NAME)))
                .setNegativeButton(R.string.tv_return_to_library, (d, which) -> cancelTvReconnect())
                .setPositiveButton(R.string.screen_retry_connection, null)
                .setOnCancelListener(d -> cancelTvReconnect()).create();
        tvReconnectDialog = dialog;
        boolean shown = com.limelight.utils.ReminderPreferences.showProgress(this, dialog,
                getText(R.string.tv_connection_lost), R.string.tv_connection_lost);
        if (shown) {
            View retry = dialog.getButton(AlertDialog.BUTTON_POSITIVE);
            retry.setVisibility(View.GONE);
            dialog.getButton(AlertDialog.BUTTON_NEGATIVE).requestFocus();
            retry.setOnClickListener(v -> {
                retry.setVisibility(View.GONE);
                dialog.getButton(AlertDialog.BUTTON_NEGATIVE).requestFocus();
                waitForTvNetwork(dialog, SystemClock.elapsedRealtime());
            });
        }
        stopConnection(() -> {
            if (tvReconnectDialog != dialog || isFinishing() || isDestroyed()) return;
            if (automatic) {
                long started = SystemClock.elapsedRealtime();
                reconnectHandler.postDelayed(() -> waitForTvNetwork(dialog, started), P2P_RECONNECT_DELAY_MS);
            } else {
                offerTvRetry(dialog, retryMessage);
            }
        });
    }

    private void waitForTvNetwork(AlertDialog dialog, long started) {
        if (tvReconnectDialog != dialog || leavingStream || streamPageStopped || isFinishing() || isDestroyed()) return;
        android.net.ConnectivityManager network = getSystemService(android.net.ConnectivityManager.class);
        boolean online = network != null && network.getActiveNetwork() != null;
        switch (P2pReconnectPolicy.tvNetworkStep(online, SystemClock.elapsedRealtime() - started)) {
            case CONNECT:
                dismissTvReconnect();
                prepareReplacementStream(1);
                break;
            case WAIT:
                dialog.setMessage(getString(R.string.tv_network_wait));
                reconnectHandler.postDelayed(() -> waitForTvNetwork(dialog, started), 500);
                break;
            case OFFER_RETRY:
                offerTvRetry(dialog, R.string.tv_network_timeout);
                break;
        }
    }

    private void offerTvRetry(AlertDialog dialog, int message) {
        if (!dialog.isShowing()) {
            Toast.makeText(this, message, Toast.LENGTH_LONG).show();
            cancelTvReconnect();
            return;
        }
        dialog.setMessage(getString(message));
        View retry = dialog.getButton(AlertDialog.BUTTON_POSITIVE);
        retry.setVisibility(View.VISIBLE);
        retry.requestFocus();
    }

    private void dismissTvReconnect() {
        if (tvReconnectDialog != null) {
            tvReconnectDialog.dismiss();
            tvReconnectDialog = null;
        }
    }

    private void cancelTvReconnect() {
        leavingStream = true;
        reconnectHandler.removeCallbacksAndMessages(null);
        dismissTvReconnect();
        finish();
    }

    private void prepareReplacementStream(int attempt) {
        if (leavingStream || streamPageStopped || isFinishing() || isDestroyed()) return;
        if (inviteRecovery == null) {
            prepareReplacementDisplay(attempt);
        } else {
            recoverInviteStream(attempt, SystemClock.elapsedRealtime());
        }
    }

    private void recoverInviteStream(int attempt, long started) {
        if (leavingStream || streamPageStopped || isFinishing() || isDestroyed() || inviteRecoveryWorker != null) return;
        boolean online = DirectInviteTunnel.recoveryNetworkReady(this);
        switch (P2pReconnectPolicy.tvNetworkStep(online, SystemClock.elapsedRealtime() - started)) {
            case WAIT:
                reconnectHandler.postDelayed(() -> recoverInviteStream(attempt, started), 500);
                return;
            case OFFER_RETRY:
                offerInviteRecoveryRetry(attempt);
                return;
            case CONNECT:
                break;
        }
        inviteRecoveryWorker = new Thread(() -> {
            final Thread worker = Thread.currentThread();
            boolean ready = false;
            try {
                inviteRecovery.reconnect(getApplicationContext(), serverCert);
                ready = true;
            } catch (InterruptedException cancelled) {
                worker.interrupt();
            } catch (java.io.IOException failure) {
                LimeLog.warning("PiuLink stream tunnel recovery failed: " + failure.getClass().getSimpleName());
            }
            final boolean recovered = ready;
            runOnUiThread(() -> {
                if (inviteRecoveryWorker != worker) return;
                inviteRecoveryWorker = null;
                if (worker.isInterrupted() || leavingStream || streamPageStopped || isFinishing() || isDestroyed()) return;
                if (recovered) prepareReplacementDisplay(attempt);
                else offerInviteRecoveryRetry(attempt);
            });
        }, "PiuLink stream tunnel recovery");
        inviteRecoveryWorker.start();
    }

    private void offerInviteRecoveryRetry(int attempt) {
        new TouchDialog(this)
                .setTitle(R.string.conn_terminated_title)
                .setMessage(R.string.p2p_recovery_failed)
                .setNeutralButton(R.string.diag_upload, (dialog, which) -> {
                    startActivity(new Intent(this, com.limelight.preferences.LogActivity.class));
                    cancelTvReconnect();
                })
                .setNegativeButton(android.R.string.cancel, (dialog, which) -> cancelTvReconnect())
                .setPositiveButton(R.string.screen_retry_connection, (dialog, which) -> prepareReplacementStream(attempt))
                .setOnCancelListener(dialog -> cancelTvReconnect())
                .show();
    }

    private void prepareReplacementDisplay(int attempt) {
        com.limelight.piulink.MonitorSelection.connectDefault(this, getIntent().getStringExtra(EXTRA_PC_UUID),
                getIntent().getStringExtra(EXTRA_HOST), getIntent().getBooleanExtra(EXTRA_SUPER_SCREEN, false),
                (index, w, h, fps, id) -> replacePreparedStream(attempt, w, h, fps, id));
    }

    private void replacePreparedStream(int attempt, int width, int height, int fps, String requestId) {
        replacePreparedStream(attempt, width, height, fps, requestId, getIntent().getBooleanExtra(EXTRA_SUPER_SCREEN, false));
    }

    private void replacePreparedStream(int attempt, int width, int height, int fps, String requestId, boolean superScreen) {
        Intent replacement = new Intent(getIntent()).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
        replacement.putExtra(EXTRA_SUPER_SCREEN, superScreen);
        replacement.putExtra(EXTRA_STREAM_WIDTH, width);
        replacement.putExtra(EXTRA_STREAM_HEIGHT, height);
        replacement.putExtra(EXTRA_STREAM_FPS, fps);
        replacement.putExtra(EXTRA_DISPLAY_PREPARATION, requestId);
        replacement.putExtra(EXTRA_P2P_RECONNECT_ATTEMPT, attempt);
        replacementStreamIntent = replacement;
        finish();
    }

    private void setLocalCursorEnabled(boolean enabled) {
        prefConfig.localCursor = enabled;
        android.preference.PreferenceManager.getDefaultSharedPreferences(this).edit()
                .putBoolean("checkbox_local_cursor", enabled).apply();
        updateLocalCursor(enabled);
        updateStreamMenuSettingStates();
    }

    private void setPerformanceOverlayEnabled(boolean enabled) {
        prefConfig.enablePerfOverlay = enabled;
        android.preference.PreferenceManager.getDefaultSharedPreferences(this).edit()
                .putBoolean("checkbox_enable_perf_overlay", enabled).apply();
        performanceOverlayView.setVisibility(enabled ? View.VISIBLE : View.GONE);
        updateStreamMenuSettingStates();
    }

    private void setPipEnabled(boolean enabled) {
        prefConfig.enablePip = enabled;
        android.preference.PreferenceManager.getDefaultSharedPreferences(this).edit()
                .putBoolean("checkbox_enable_pip", enabled).apply();
        if (!enabled) {
            stopBackgroundStreamService();
        }
        updatePipAutoEnter();
        updateStreamMenuSettingStates();
    }

    private void updateStreamMenuSettingStates() {
        if (localCursorMenuButton instanceof android.widget.Switch)
            ((android.widget.Switch)localCursorMenuButton).setChecked(prefConfig.localCursor);
        else updateBooleanMenuButton(localCursorMenuButton,
                R.string.title_checkbox_local_cursor, prefConfig.localCursor);
        if (performanceMenuButton instanceof android.widget.Switch)
            ((android.widget.Switch)performanceMenuButton).setChecked(prefConfig.enablePerfOverlay);
        else updateBooleanMenuButton(performanceMenuButton,
                R.string.title_enable_perf_overlay, prefConfig.enablePerfOverlay);
        updateBooleanMenuButton(pipMenuButton,
                R.string.menu_auto_pip, prefConfig.enablePip);
        if (backgroundDurationMenuButton != null) {
            SharedPreferences preferences = android.preference.PreferenceManager
                    .getDefaultSharedPreferences(this);
            String minutes = preferences.getString("list_background_timeout", "15");
            String state = "0".equals(minutes)
                    ? getString(R.string.background_duration_never)
                    : getString(R.string.background_duration_minutes_compact, minutes);
            backgroundDurationMenuButton.setText(getString(R.string.background_stream_duration) + " · " + state);
            backgroundDurationMenuButton.setContentDescription(getString(R.string.background_stream_duration) + " · " + state);
        }
    }

    private void updateBooleanMenuButton(TextView button, int titleResource, boolean enabled) {
        if (button == null) return;
        button.setText(getString(titleResource) + " · " +
                getString(enabled ? R.string.setting_state_on : R.string.setting_state_off));
        button.setContentDescription(getString(titleResource) + " · " +
                getString(enabled ? R.string.setting_state_on : R.string.setting_state_off));
        button.setSelected(enabled);
    }

    private void setStreamMenuOpen(boolean open, boolean animate) {
        if (isHidingOverlays || streamMenuPanel == null || streamMenuHandle == null || open == streamMenuOpen) return;
        streamMenuPanel.animate().cancel();
        streamMenuOpen = open;
        if (open) { hidePcKeyboard(); refreshStreamBitrateLabel(); }
        if (open) { releaseForwardedKeys(); streamView.invalidateInputSession(); }
        syncKeyboardOwner();
        int travel = streamMenuPanel.getWidth() > 0 ? streamMenuPanel.getWidth() : dpToPixels(300);
        if (open) {
            if (shortcutRailOpen) setShortcutRailOpen(false, false);
            streamMenuHandle.setVisibility(View.GONE);
            streamMenuPanel.setVisibility(View.VISIBLE);
            streamMenuPanel.setTranslationX(animate ? -travel : 0);
            streamMenuPanel.animate().translationX(0).setDuration(animate ? 180 : 0)
                    .setInterpolator(new DecelerateInterpolator()).start();
            attachStreamDisplayControls();
            revealStreamMenuTab(!streamMenuPanel.isInTouchMode());
            updateStreamOverlayScrim();
            return;
        }

        detachStreamDisplayControls();
        if (streamMenuPanel.hasFocus()) streamView.requestFocus();
        if (animate && streamMenuPanel.getVisibility() == View.VISIBLE) {
            streamMenuPanel.animate().translationX(-travel).setDuration(160)
                    .setInterpolator(new DecelerateInterpolator()).withEndAction(() -> {
                        streamMenuPanel.setVisibility(View.GONE);
                        streamMenuPanel.setTranslationX(0);
                        if (!isHidingOverlays) streamMenuHandle.setVisibility(View.VISIBLE);
                    }).start();
        }
        else {
            streamMenuPanel.setVisibility(View.GONE);
            streamMenuPanel.setTranslationX(0);
            if (!isHidingOverlays) streamMenuHandle.setVisibility(View.VISIBLE);
        }
        updateStreamOverlayScrim();
    }

    private void enterBackgroundFromMenu() {
        if (!connected || !getPackageManager().hasSystemFeature(PackageManager.FEATURE_PICTURE_IN_PICTURE)) {
            Toast.makeText(this, R.string.background_stream_unavailable, Toast.LENGTH_SHORT).show();
            return;
        }
        try {
            if (enterPictureInPictureMode(getPictureInPictureParams(false))) {
                backgroundTransitionRequested = true;
                startBackgroundStreamService();
            } else {
                Toast.makeText(this, R.string.background_stream_unavailable, Toast.LENGTH_SHORT).show();
            }
        }
        catch (IllegalStateException | IllegalArgumentException exception) {
            Toast.makeText(this, R.string.background_stream_unavailable, Toast.LENGTH_SHORT).show();
        }
    }

    private void disconnectFromStreamMenu() {
        if (leavingStream) return;
        leavingStream = true;
        stopBackgroundStreamService();
        displayedFailureDialog = true;
        reconnectHandler.removeCallbacksAndMessages(null);
        setInputGrabState(false);
        LimeLog.info("Leaving stream from menu; finishing Activity before connection cleanup");
        stopConnection(null, !television);
        finish();
    }

    private AlertDialog leaveConfirmDialog;

    private void confirmTvLeave() {
        confirmLeaveStream();
    }

    private void confirmLeaveStream() {
        if (leavingStream || isFinishing() || isDestroyed()) return;
        if (leaveConfirmDialog != null && leaveConfirmDialog.isShowing()) return;
        AlertDialog dialog = com.limelight.utils.ReminderPreferences.confirm(this, R.string.tv_leave_title,
                getText(R.string.tv_leave_title), getText(R.string.tv_leave_message), R.string.stream_disconnect,
                R.string.tv_continue_stream, this::disconnectFromStreamMenu,
                () -> { if (streamView != null) streamView.requestFocus(); });
        leaveConfirmDialog = dialog;
        if (dialog != null) {
            dialog.setOnDismissListener(d -> {
                if (leaveConfirmDialog == dialog) leaveConfirmDialog = null;
            });
            dialog.getButton(AlertDialog.BUTTON_NEGATIVE).requestFocus();
        }
    }

    public static void disconnectBackgroundStream(String session) {
        // BroadcastReceiver callbacks run on the main thread, as do PiP and resume callbacks.
        Game game = activeInstance;
        if (session != null && game != null && session.equals(game.backgroundSession)) {
            game.disconnectFromStreamMenu();
        }
    }

    private void applyCursorSize(int percent) {
        if (touchCursor == null) return;
        touchCursor.setPivotX(0);
        touchCursor.setPivotY(0);
        touchCursor.setScaleX(percent / 100f);
        touchCursor.setScaleY(percent / 100f);
    }

    private void showTouchpadSpeedDialog() {
        String[] values = getResources().getStringArray(R.array.touchpad_pointer_speed_values);
        int current = java.util.Arrays.asList(values).indexOf(Integer.toString(prefConfig.touchpadSpeedPercent));
        TouchDialog.positionOnStreamLeft(new TouchDialog(this)
                .setTitle(R.string.touchpad_pointer_speed)
                .setSingleChoiceItems(R.array.touchpad_pointer_speed_labels, current, (dialog, which) -> {
                    prefConfig.touchpadSpeedPercent = Integer.parseInt(values[which]);
                    android.preference.PreferenceManager.getDefaultSharedPreferences(this).edit()
                            .putString(PreferenceConfiguration.TOUCHPAD_SPEED_PREF, values[which]).apply();
                    dialog.dismiss();
                }).show(), this);
    }

    private void showBackgroundDurationDialog() {
        final int[] values = { 5, 15, 30, 60, 0 };
        String[] labels = getResources().getStringArray(R.array.background_stream_duration_names);
        SharedPreferences preferences = android.preference.PreferenceManager
                .getDefaultSharedPreferences(this);
        int current;
        try { current = Integer.parseInt(preferences.getString("list_background_timeout", "15")); }
        catch (NumberFormatException exception) { current = 15; }
        int selected = 1;
        for (int i = 0; i < values.length; i++) if (values[i] == current) selected = i;
        TouchDialog.positionOnStreamLeft(new TouchDialog(this)
                .setTitle(R.string.background_stream_duration)
                .setSingleChoiceItems(labels, selected, (dialog, which) -> {
                    preferences.edit().putString("list_background_timeout",
                            Integer.toString(values[which])).apply();
                    updateStreamMenuSettingStates();
                    dialog.dismiss();
                }).show(), this);
    }

    private TextView addShortcutRailButton(String label,
                                           int contentDescriptionResource,
                                           View.OnClickListener clickListener,
                                           boolean compact) {
        TextView button = new TextView(this);
        button.setText(label);
        button.setTextColor(0xFFFFFFFF);
        button.setTextSize(14f);
        button.setSingleLine(true);
        button.setEllipsize(android.text.TextUtils.TruncateAt.END);
        button.setGravity(android.view.Gravity.CENTER);
        button.setContentDescription(getString(contentDescriptionResource));
        button.setBackgroundResource(R.drawable.bg_tv_rail_button);
        button.setClickable(true);
        button.setFocusable(true);
        // Avoid the first tap being used only to reclaim focus after the user touches
        // the streamed desktop. D-pad navigation still works outside touch mode.
        button.setFocusableInTouchMode(false);
        button.setDefaultFocusHighlightEnabled(false);
        button.setOnClickListener(clickListener);
        button.setPadding(dpToPixels(8), dpToPixels(2), dpToPixels(8), dpToPixels(2));

        GridLayout.LayoutParams params = new GridLayout.LayoutParams();
        params.width = 0;
        params.height = dpToPixels(48);
        params.columnSpec = GridLayout.spec(GridLayout.UNDEFINED, compact ? 2 : 1, 1f);
        int gap = dpToPixels(3);
        params.setMargins(gap, gap, gap, gap);
        shortcutRailItems.addView(button, params);
        return button;
    }

    private void focusFirstShortcutRailButton() {
        if (shortcutRailItems == null || shortcutRailItems.getChildCount() == 0) {
            return;
        }
        View firstButton = shortcutRailItems.getChildAt(0);
        firstButton.post(() -> {
            firstButton.requestFocus();
            shortcutRail.smoothScrollTo(0, firstButton.getTop());
        });
    }

    private void moveOverlayFocus(int direction) {
        if (streamMenuOpen) {
            ArrayList<View> order = new ArrayList<>();
            order.add(streamMenuClose);
            order.add(streamTabButtons[selectedStreamTab.ordinal()]);
            streamMenuPage(selectedStreamTab).addFocusables(order, View.FOCUS_DOWN, View.FOCUSABLES_ALL);
            order.add(streamMenuExit);
            for (int i = order.size() - 1; i >= 0; i--) {
                View candidate = order.get(i);
                if (!candidate.isShown() || !candidate.isEnabled()) order.remove(i);
            }
            int current = order.indexOf(getCurrentFocus());
            if (current < 0) {
                revealStreamMenuTab(true);
                return;
            }
            View next = order.get(Math.max(0, Math.min(order.size() - 1, current + direction)));
            focusStreamMenuView(next);
            return;
        }

        if (!shortcutRailOpen || shortcutRailItems == null || shortcutRailItems.getChildCount() == 0) return;
        View focused = getCurrentFocus();
        int current = shortcutRailItems.indexOfChild(focused);
        int position = current < 0 ? 0 :
                Math.max(0, Math.min(shortcutRailItems.getChildCount() - 1, current + direction));
        View next = shortcutRailItems.getChildAt(position);
        next.requestFocus();
        if (shortcutRail != null) shortcutRail.smoothScrollTo(0, next.getTop());
        LimeLog.info("Moved overlay focus to index=" + position);
    }

    private void moveStreamMenuHorizontal(int direction) {
        View focused = getCurrentFocus();
        TextView selected = streamTabButtons[selectedStreamTab.ordinal()];
        if (focused == selected) {
            int keyOffset = streamMenuPanel.getLayoutDirection() == View.LAYOUT_DIRECTION_RTL ? -direction : direction;
            int next = selectedStreamTab.ordinal() + keyOffset;
            if (next >= 0 && next < streamTabButtons.length) {
                selectStreamMenuTab(StreamMenuTab.values()[next], true);
            }
            return;
        }

        LinearLayout page = streamMenuPage(selectedStreamTab);
        if (page.hasFocus()) {
            int focusDirection = direction < 0 ? View.FOCUS_LEFT : View.FOCUS_RIGHT;
            View sibling = FocusFinder.getInstance().findNextFocus(page, focused, focusDirection);
            if (sibling != null && sibling.isEnabled()) {
                focusStreamMenuView(sibling);
                return;
            }
        }
        revealStreamMenuTab(true);
    }

    private void focusStreamMenuView(View view) {
        view.requestFocus();
        view.requestRectangleOnScreen(new Rect(0, 0, view.getWidth(), view.getHeight()));
    }

    private boolean isRemoteDpadEvent(KeyEvent event) {
        int source = event.getSource();
        if (television && TvStreamKeys.controller(inputSources(event))) return false;
        return (source & InputDevice.SOURCE_DPAD) == InputDevice.SOURCE_DPAD &&
                (source & InputDevice.SOURCE_GAMEPAD) != InputDevice.SOURCE_GAMEPAD &&
                (source & InputDevice.SOURCE_JOYSTICK) != InputDevice.SOURCE_JOYSTICK;
    }

    private boolean handleStreamOverlayNavigation(int keyCode, KeyEvent event) {
        if (keyCode != KeyEvent.KEYCODE_DPAD_LEFT && keyCode != KeyEvent.KEYCODE_DPAD_RIGHT) {
            return false;
        }

        if (!isRemoteDpadEvent(event)) {
            return false;
        }

        // The stream owns focus and forwards gamepad D-pad events to the host. Only a TV
        // remote may use these directions for PiuLink's visible edge affordances.
        if (event.getAction() == KeyEvent.ACTION_UP || event.getRepeatCount() > 0) {
            return true;
        }
        if (event.getAction() != KeyEvent.ACTION_DOWN) {
            return false;
        }

        if (keyCode == KeyEvent.KEYCODE_DPAD_LEFT && streamMenuHandle != null &&
                !isHidingOverlays) {
            LimeLog.info("Opening stream menu from DPAD left: device=" +
                    event.getDeviceId() + " source=" + event.getSource());
            showStreamMenu();
            return true;
        }
        if (keyCode == KeyEvent.KEYCODE_DPAD_RIGHT && shortcutRail != null &&
                shortcutRailItems != null && shortcutRailItems.getChildCount() > 0 &&
                !isHidingOverlays) {
            LimeLog.info("Opening shortcut rail from DPAD right: device=" +
                    event.getDeviceId() + " source=" + event.getSource());
            if (!shortcutRailOpen) {
                setShortcutRailOpen(true, true);
            }
            focusFirstShortcutRailButton();
            return true;
        }
        return false;
    }

    private boolean handleStreamOverlayMotionNavigation(MotionEvent event) {
        if ((event.getSource() & InputDevice.SOURCE_CLASS_JOYSTICK) == 0 ||
                event.getActionMasked() != MotionEvent.ACTION_MOVE) {
            return false;
        }

        float hatX = event.getAxisValue(MotionEvent.AXIS_HAT_X);
        float hatY = event.getAxisValue(MotionEvent.AXIS_HAT_Y);
        int direction = hatX <= -0.5f ? -1 : hatX >= 0.5f ? 1 : 0;
        int verticalDirection = hatY <= -0.5f ? -1 : hatY >= 0.5f ? 1 : 0;
        if (streamMenuOpen || shortcutRailOpen) {
            int previousVerticalDirection = overlayHatYDirection;
            if (verticalDirection != overlayHatYDirection) {
                overlayHatYDirection = verticalDirection;
                if (verticalDirection != 0) {
                    moveOverlayFocus(verticalDirection);
                    return true;
                }
            }
            if (hatY != 0 || previousVerticalDirection != 0) return true;
        }
        if (streamMenuOpen) {
            int previousDirection = overlayHatDirection;
            overlayHatDirection = direction;
            if (direction != 0 && direction != previousDirection) moveStreamMenuHorizontal(direction);
            return hatX != 0 || previousDirection != 0;
        }
        if (shortcutRailOpen || isHidingOverlays) {
            if (overlayHatDirection != 0 && direction == 0) {
                overlayHatDirection = 0;
                return true;
            }
            return false;
        }

        // With no overlay open, every controller HAT direction belongs to the streamed game.
        // Reset overlay-only tracking and let ControllerHandler forward this event unchanged.
        overlayHatDirection = 0;
        overlayHatYDirection = 0;
        return false;
    }

    private String getShortcutRailGlyph(String action) {
        switch (action) {
            case ShortcutRailConfiguration.WINDOW_NEXT:
                return getString(R.string.shortcut_label_window_next);
            case ShortcutRailConfiguration.WINDOW_PREVIOUS:
                return getString(R.string.shortcut_label_window_previous);
            case ShortcutRailConfiguration.TASK_VIEW:
                return getString(R.string.shortcut_label_task_view);
            case ShortcutRailConfiguration.SHOW_DESKTOP:
                return getString(R.string.shortcut_label_show_desktop);
            case ShortcutRailConfiguration.CLOSE_WINDOW:
                return getString(R.string.shortcut_label_close_window);
            case ShortcutRailConfiguration.TASK_MANAGER:
                return getString(R.string.shortcut_label_task_manager);
            case ShortcutRailConfiguration.COPY:
                return getString(R.string.shortcut_label_copy);
            case ShortcutRailConfiguration.PASTE:
                return getString(R.string.shortcut_label_paste);
            case ShortcutRailConfiguration.UNDO:
                return getString(R.string.shortcut_label_undo);
            case ShortcutRailConfiguration.ESCAPE:
                return "Esc";
            case ShortcutRailConfiguration.KEYBOARD:
                return getString(R.string.shortcut_label_keyboard);
            default:
                return "?";
        }
    }

    private int getShortcutRailDescription(String action) {
        switch (action) {
            case ShortcutRailConfiguration.WINDOW_NEXT:
                return R.string.shortcut_action_window_next;
            case ShortcutRailConfiguration.WINDOW_PREVIOUS:
                return R.string.shortcut_action_window_previous;
            case ShortcutRailConfiguration.TASK_VIEW:
                return R.string.shortcut_action_task_view;
            case ShortcutRailConfiguration.SHOW_DESKTOP:
                return R.string.shortcut_action_show_desktop;
            case ShortcutRailConfiguration.CLOSE_WINDOW:
                return R.string.shortcut_action_close_window;
            case ShortcutRailConfiguration.TASK_MANAGER:
                return R.string.shortcut_action_task_manager;
            case ShortcutRailConfiguration.COPY:
                return R.string.shortcut_action_copy;
            case ShortcutRailConfiguration.PASTE:
                return R.string.shortcut_action_paste;
            case ShortcutRailConfiguration.UNDO:
                return R.string.shortcut_action_undo;
            case ShortcutRailConfiguration.ESCAPE:
                return R.string.shortcut_action_escape;
            case ShortcutRailConfiguration.KEYBOARD:
                return R.string.shortcut_action_keyboard;
            default:
                return R.string.title_shortcut_rail_actions;
        }
    }

    private int getShortcutRailKeyCode(String action) {
        ShortcutChord chord = keySettings.chord(action);
        return chord == null ? KeyEvent.KEYCODE_UNKNOWN : chord.getKeyCode();
    }

    private byte getShortcutRailModifiers(String action) {
        ShortcutChord chord = keySettings.chord(action);
        return chord == null ? 0 : chord.getModifiers();
    }

    private void beginShortcutRailChord(String action) {
        releaseActiveShortcutRailChord();
        int keyCode = getShortcutRailKeyCode(action);
        if (keyCode == KeyEvent.KEYCODE_UNKNOWN || conn == null || keyboardTranslator == null) {
            LimeLog.warning("Unable to map shortcut rail action: " + action);
            return;
        }

        byte modifiers = getShortcutRailModifiers(action);
        sendShortcutModifiers(RAIL_KEYS, modifiers, true);
        if (!sendTranslatedShortcutKey(RAIL_KEYS, keyCode, KeyboardPacket.KEY_DOWN)) {
            sendShortcutModifiers(RAIL_KEYS, modifiers, false);
            return;
        }

        activeShortcutRailAction = action;
        activeShortcutRailKeyCode = keyCode;
        activeShortcutRailModifiers = modifiers;
    }

    private void releaseShortcutRailChord(String action) {
        if (action.equals(activeShortcutRailAction)) {
            releaseActiveShortcutRailChord();
        }
    }

    private void releaseActiveShortcutRailChord() {
        if (activeShortcutRailKeyCode == KeyEvent.KEYCODE_UNKNOWN) {
            return;
        }

        if (conn != null && keyboardTranslator != null) {
            sendTranslatedShortcutKey(RAIL_KEYS, activeShortcutRailKeyCode, KeyboardPacket.KEY_UP);
            sendShortcutModifiers(RAIL_KEYS, activeShortcutRailModifiers, false);
        }
        activeShortcutRailAction = null;
        activeShortcutRailKeyCode = KeyEvent.KEYCODE_UNKNOWN;
        activeShortcutRailModifiers = 0;
    }

    private void sendShortcutModifiers(int owner, byte modifiers, boolean down) {
        int[] keyCodes = {
                KeyEvent.KEYCODE_CTRL_LEFT,
                KeyEvent.KEYCODE_SHIFT_LEFT,
                KeyEvent.KEYCODE_ALT_LEFT,
                KeyEvent.KEYCODE_META_LEFT
        };
        byte[] masks = {
                KeyboardPacket.MODIFIER_CTRL,
                KeyboardPacket.MODIFIER_SHIFT,
                KeyboardPacket.MODIFIER_ALT,
                KeyboardPacket.MODIFIER_META
        };

        if (down) {
            for (int index = 0; index < keyCodes.length; index++) {
                if ((modifiers & masks[index]) != 0) {
                    sendTranslatedShortcutKey(owner, keyCodes[index], KeyboardPacket.KEY_DOWN);
                }
            }
        }
        else {
            for (int index = keyCodes.length - 1; index >= 0; index--) {
                if ((modifiers & masks[index]) != 0) {
                    sendTranslatedShortcutKey(owner, keyCodes[index], KeyboardPacket.KEY_UP);
                }
            }
        }
    }

    private boolean sendTranslatedShortcutKey(int owner, int androidKeyCode, byte direction) {
        short translated = keyboardTranslator.translate(androidKeyCode, -1);
        if (translated == 0) {
            LimeLog.warning("Unable to map shortcut key: " + androidKeyCode);
            return false;
        }
        sendOwnedKey(owner, androidKeyCode, androidKeyCode, translated, direction == KeyboardPacket.KEY_DOWN, (byte)0, null);
        return true;
    }

    private void updateLocalCursor(boolean enabled) {
        int generation = ++cursorUpdateGeneration;
        cursorHandler.removeCallbacksAndMessages(null);
        touchCursorAck = false;
        hideTouchPointer();
        updatePointerTracking();
        cursorVisible = false;
        inputCaptureProvider.hideCursor();
        if (!connected || conn == null || !conn.supportsPiuLinkControl()) return;
        if (conn.setHostCursorHidden(enabled)) requestCursorMode(conn, enabled, generation, 0);
    }

    private void requestCursorMode(NvConnection session, boolean enabled, int generation, int poll) {
        if (generation != cursorUpdateGeneration || !connected || session != conn) return;
        int ack = session.getHostCursorMode();
        if (ack == (enabled ? 1 : 2)) {
            cursorVisible = enabled;
            DiagnosticReport.playbackEvent("stream.android.cursor_mode",
                    "PiuLink local cursor " + (enabled ? "enabled" : "disabled"), ack);
            if (enabled) {
                touchCursorAck = prefConfig.touchscreenTrackpad;
                touchCursorActive = touchCursorAck;
                if (touchCursorActive) updatePointerTracking();
                else inputCaptureProvider.showCursor();
                cursorHandler.postDelayed(() -> monitorHostCursor(session, generation), 500);
            }
            return;
        }
        if (ack == 0 || poll >= 24) {
            DiagnosticReport.playbackEvent("stream.android.cursor_mode",
                    "PiuLink local cursor did not receive confirmation", 0);
            // An unacknowledged hide may have taken effect. Restore the remote cursor explicitly.
            if (enabled) session.setHostCursorHidden(false);
            return;
        }
        cursorHandler.postDelayed(() -> requestCursorMode(session, enabled, generation, poll + 1), 100);
    }

    private void monitorHostCursor(NvConnection session, int generation) {
        if (generation != cursorUpdateGeneration || !connected || session != conn) return;
        if (session.getHostCursorMode() != 1) {
            // The Host restores its captured cursor if another streaming client joins.
            DiagnosticReport.playbackEvent("stream.android.cursor_mode",
                    "PiuLink local cursor released by Host", 2);
            touchCursorAck = false;
            hideTouchPointer();
            updatePointerTracking();
            cursorVisible = false;
            inputCaptureProvider.hideCursor();
            return;
        }
        cursorHandler.postDelayed(() -> monitorHostCursor(session, generation), 500);
    }

    private void restoreHostCursorCapture() {
        ++cursorUpdateGeneration;
        cursorHandler.removeCallbacksAndMessages(null);
        touchCursorAck = false;
        hideTouchPointer();
        updatePointerTracking();
        cursorVisible = false;
        if (conn != null) conn.setHostCursorHidden(false);
    }

    private void setShortcutRailOpen(boolean open, boolean animate) {
        if (usesBottomShortcuts()) return;
        if (!prefConfig.shortcutRailEnabled || isHidingOverlays ||
                shortcutRail == null || shortcutRailHandle == null) {
            return;
        }

        shortcutRail.animate().cancel();
        shortcutRailHandle.animate().cancel();
        if (open && streamMenuOpen) setStreamMenuOpen(false, false);
        shortcutRailOpen = open;
        if (open) { releaseForwardedKeys(); streamView.invalidateInputSession(); }
        syncKeyboardOwner();
        int travel = shortcutRail.getWidth() > 0 ? shortcutRail.getWidth() : dpToPixels(190);
        if (open) {
            shortcutRailHandle.setVisibility(View.GONE);
            shortcutRail.setVisibility(View.VISIBLE);
            shortcutRail.setTranslationX(animate ? travel : 0);
            shortcutRail.animate()
                    .translationX(0)
                    .setDuration(animate ? 180 : 0)
                    .setInterpolator(new DecelerateInterpolator())
                    .start();
        }
        else if (animate && shortcutRail.getVisibility() == View.VISIBLE) {
            shortcutRail.animate()
                    .translationX(travel)
                    .setDuration(160)
                    .setInterpolator(new DecelerateInterpolator())
                    .withEndAction(() -> {
                        shortcutRail.setVisibility(View.GONE);
                        shortcutRail.setTranslationX(0);
                        if (!isHidingOverlays) {
                            shortcutRailHandle.setVisibility(View.VISIBLE);
                        }
                    })
                    .start();
        }
        else {
            shortcutRail.setVisibility(View.GONE);
            shortcutRail.setTranslationX(0);
            shortcutRailHandle.setVisibility(View.VISIBLE);
        }
        updateStreamOverlayScrim();
    }

    private void updateStreamOverlayScrim() {

        updateMicControls();
        if (streamOverlayScrim != null) {
            streamOverlayScrim.setVisibility(streamMenuOpen || shortcutRailOpen
                    ? View.VISIBLE : View.GONE);
        }
    }

    private void restoreShortcutRailVisibility() {
        if (usesBottomShortcuts()) {
            View dock = findViewById(R.id.streamQuickDock);
            if (dock != null) dock.setVisibility(View.VISIBLE);
            return;
        }
        if (shortcutRail == null || shortcutRailHandle == null ||
                !prefConfig.shortcutRailEnabled ||
                ShortcutRailConfiguration.orderedSelection(prefConfig.shortcutRailActions).isEmpty()) {
            return;
        }

        shortcutRail.setVisibility(shortcutRailOpen ? View.VISIBLE : View.GONE);
        shortcutRail.setTranslationX(0);
        shortcutRailHandle.setVisibility(shortcutRailOpen ? View.GONE : View.VISIBLE);
    }

    private byte getLiTouchTypeFromEvent(MotionEvent event) {
        switch (event.getActionMasked()) {
            case MotionEvent.ACTION_DOWN:
            case MotionEvent.ACTION_POINTER_DOWN:
                return MoonBridge.LI_TOUCH_EVENT_DOWN;

            case MotionEvent.ACTION_UP:
            case MotionEvent.ACTION_POINTER_UP:
                if ((event.getFlags() & MotionEvent.FLAG_CANCELED) != 0) {
                    return MoonBridge.LI_TOUCH_EVENT_CANCEL;
                }
                else {
                    return MoonBridge.LI_TOUCH_EVENT_UP;
                }

            case MotionEvent.ACTION_MOVE:
                return MoonBridge.LI_TOUCH_EVENT_MOVE;

            case MotionEvent.ACTION_CANCEL:
                // ACTION_CANCEL applies to *all* pointers in the gesture, so it maps to CANCEL_ALL
                // rather than CANCEL. For a single pointer cancellation, that's indicated via
                // FLAG_CANCELED on a ACTION_POINTER_UP.
                // https://developer.android.com/develop/ui/views/touch-and-input/gestures/multi
                return MoonBridge.LI_TOUCH_EVENT_CANCEL_ALL;

            case MotionEvent.ACTION_HOVER_ENTER:
            case MotionEvent.ACTION_HOVER_MOVE:
                return MoonBridge.LI_TOUCH_EVENT_HOVER;

            case MotionEvent.ACTION_HOVER_EXIT:
                return MoonBridge.LI_TOUCH_EVENT_HOVER_LEAVE;

            case MotionEvent.ACTION_BUTTON_PRESS:
            case MotionEvent.ACTION_BUTTON_RELEASE:
                return MoonBridge.LI_TOUCH_EVENT_BUTTON_ONLY;

            default:
               return -1;
        }
    }

    private float[] getStreamViewRelativeNormalizedXY(View view, MotionEvent event, int pointerIndex) {
        float normalizedX = event.getX(pointerIndex);
        float normalizedY = event.getY(pointerIndex);

        // For the containing background view, we must subtract the origin
        // of the StreamView to get video-relative coordinates.
        if (view != streamView) {
            normalizedX = (normalizedX + view.getX() - streamView.getX()) / streamView.getScaleX();
            normalizedY = (normalizedY + view.getY() - streamView.getY()) / streamView.getScaleY();
        }

        normalizedX = Math.max(normalizedX, 0.0f);
        normalizedY = Math.max(normalizedY, 0.0f);

        normalizedX = Math.min(normalizedX, streamView.getWidth());
        normalizedY = Math.min(normalizedY, streamView.getHeight());

        normalizedX /= streamView.getWidth();
        normalizedY /= streamView.getHeight();

        return new float[] { normalizedX, normalizedY };
    }

    private static float normalizeValueInRange(float value, InputDevice.MotionRange range) {
        return (value - range.getMin()) / range.getRange();
    }

    private static float getPressureOrDistance(MotionEvent event, int pointerIndex) {
        InputDevice dev = event.getDevice();
        switch (event.getActionMasked()) {
            case MotionEvent.ACTION_HOVER_ENTER:
            case MotionEvent.ACTION_HOVER_MOVE:
            case MotionEvent.ACTION_HOVER_EXIT:
                // Hover events report distance
                if (dev != null) {
                    InputDevice.MotionRange distanceRange = dev.getMotionRange(MotionEvent.AXIS_DISTANCE, event.getSource());
                    if (distanceRange != null) {
                        return normalizeValueInRange(event.getAxisValue(MotionEvent.AXIS_DISTANCE, pointerIndex), distanceRange);
                    }
                }
                return 0.0f;

            default:
                // Other events report pressure
                return event.getPressure(pointerIndex);
        }
    }

    private static short getRotationDegrees(MotionEvent event, int pointerIndex) {
        InputDevice dev = event.getDevice();
        if (dev != null) {
            if (dev.getMotionRange(MotionEvent.AXIS_ORIENTATION, event.getSource()) != null) {
                short rotationDegrees = (short) Math.toDegrees(event.getOrientation(pointerIndex));
                if (rotationDegrees < 0) {
                    rotationDegrees += 360;
                }
                return rotationDegrees;
            }
        }
        return MoonBridge.LI_ROT_UNKNOWN;
    }

    private static float[] polarToCartesian(float r, float theta) {
        return new float[] { (float)(r * Math.cos(theta)), (float)(r * Math.sin(theta)) };
    }

    private static float cartesianToR(float[] point) {
        return (float)Math.sqrt(Math.pow(point[0], 2) + Math.pow(point[1], 2));
    }

    private float[] getStreamViewNormalizedContactArea(MotionEvent event, int pointerIndex) {
        float orientation;

        // If the orientation is unknown, we'll just assume it's at a 45 degree angle and scale it by
        // X and Y scaling factors evenly.
        if (event.getDevice() == null || event.getDevice().getMotionRange(MotionEvent.AXIS_ORIENTATION, event.getSource()) == null) {
            orientation = (float)(Math.PI / 4);
        }
        else {
            orientation = event.getOrientation(pointerIndex);
        }

        float contactAreaMajor, contactAreaMinor;
        switch (event.getActionMasked()) {
            // Hover events report the tool size
            case MotionEvent.ACTION_HOVER_ENTER:
            case MotionEvent.ACTION_HOVER_MOVE:
            case MotionEvent.ACTION_HOVER_EXIT:
                contactAreaMajor = event.getToolMajor(pointerIndex);
                contactAreaMinor = event.getToolMinor(pointerIndex);
                break;

            // Other events report contact area
            default:
                contactAreaMajor = event.getTouchMajor(pointerIndex);
                contactAreaMinor = event.getTouchMinor(pointerIndex);
                break;
        }

        // The contact area major axis is parallel to the orientation, so we simply convert
        // polar to cartesian coordinates using the orientation as theta.
        float[] contactAreaMajorCartesian = polarToCartesian(contactAreaMajor, orientation);

        // The contact area minor axis is perpendicular to the contact area major axis (and thus
        // the orientation), so rotate the orientation angle by 90 degrees.
        float[] contactAreaMinorCartesian = polarToCartesian(contactAreaMinor, (float)(orientation + (Math.PI / 2)));

        // Normalize the contact area to the stream view size
        contactAreaMajorCartesian[0] = Math.min(Math.abs(contactAreaMajorCartesian[0]), streamView.getWidth()) / streamView.getWidth();
        contactAreaMinorCartesian[0] = Math.min(Math.abs(contactAreaMinorCartesian[0]), streamView.getWidth()) / streamView.getWidth();
        contactAreaMajorCartesian[1] = Math.min(Math.abs(contactAreaMajorCartesian[1]), streamView.getHeight()) / streamView.getHeight();
        contactAreaMinorCartesian[1] = Math.min(Math.abs(contactAreaMinorCartesian[1]), streamView.getHeight()) / streamView.getHeight();

        // Convert the normalized values back into polar coordinates
        return new float[] { cartesianToR(contactAreaMajorCartesian), cartesianToR(contactAreaMinorCartesian) };
    }

    private boolean sendPenEventForPointer(View view, MotionEvent event, byte eventType, byte toolType, int pointerIndex) {
        byte penButtons = 0;
        if ((event.getButtonState() & MotionEvent.BUTTON_STYLUS_PRIMARY) != 0) {
            penButtons |= MoonBridge.LI_PEN_BUTTON_PRIMARY;
        }
        if ((event.getButtonState() & MotionEvent.BUTTON_STYLUS_SECONDARY) != 0) {
            penButtons |= MoonBridge.LI_PEN_BUTTON_SECONDARY;
        }

        byte tiltDegrees = MoonBridge.LI_TILT_UNKNOWN;
        InputDevice dev = event.getDevice();
        if (dev != null) {
            if (dev.getMotionRange(MotionEvent.AXIS_TILT, event.getSource()) != null) {
                tiltDegrees = (byte)Math.toDegrees(event.getAxisValue(MotionEvent.AXIS_TILT, pointerIndex));
            }
        }

        float[] normalizedCoords = getStreamViewRelativeNormalizedXY(view, event, pointerIndex);
        float[] normalizedContactArea = getStreamViewNormalizedContactArea(event, pointerIndex);
        return conn.sendPenEvent(eventType, toolType, penButtons,
                normalizedCoords[0], normalizedCoords[1],
                getPressureOrDistance(event, pointerIndex),
                normalizedContactArea[0], normalizedContactArea[1],
                getRotationDegrees(event, pointerIndex), tiltDegrees) != MoonBridge.LI_ERR_UNSUPPORTED;
    }

    private static byte convertToolTypeToStylusToolType(MotionEvent event, int pointerIndex) {
        switch (event.getToolType(pointerIndex)) {
            case MotionEvent.TOOL_TYPE_ERASER:
                return MoonBridge.LI_TOOL_TYPE_ERASER;
            case MotionEvent.TOOL_TYPE_STYLUS:
                return MoonBridge.LI_TOOL_TYPE_PEN;
            default:
                return MoonBridge.LI_TOOL_TYPE_UNKNOWN;
        }
    }

    private boolean trySendPenEvent(View view, MotionEvent event) {
        byte eventType = getLiTouchTypeFromEvent(event);
        if (eventType < 0) {
            return false;
        }

        if (event.getActionMasked() == MotionEvent.ACTION_MOVE) {
            // Move events may impact all active pointers
            boolean handledStylusEvent = false;
            for (int i = 0; i < event.getPointerCount(); i++) {
                byte toolType = convertToolTypeToStylusToolType(event, i);
                if (toolType == MoonBridge.LI_TOOL_TYPE_UNKNOWN) {
                    // Not a stylus pointer, so skip it
                    continue;
                }
                else {
                    // This pointer is a stylus, so we'll report that we handled this event
                    handledStylusEvent = true;
                }

                if (!sendPenEventForPointer(view, event, eventType, toolType, i)) {
                    // Pen events aren't supported by the host
                    return false;
                }
            }
            return handledStylusEvent;
        }
        else if (event.getActionMasked() == MotionEvent.ACTION_CANCEL) {
            // Cancel impacts all active pointers
            return conn.sendPenEvent(MoonBridge.LI_TOUCH_EVENT_CANCEL_ALL, MoonBridge.LI_TOOL_TYPE_UNKNOWN, (byte)0,
                    0, 0, 0, 0, 0,
                    MoonBridge.LI_ROT_UNKNOWN, MoonBridge.LI_TILT_UNKNOWN) != MoonBridge.LI_ERR_UNSUPPORTED;
        }
        else {
            // Up, Down, and Hover events are specific to the action index
            byte toolType = convertToolTypeToStylusToolType(event, event.getActionIndex());
            if (toolType == MoonBridge.LI_TOOL_TYPE_UNKNOWN) {
                // Not a stylus event
                return false;
            }
            return sendPenEventForPointer(view, event, eventType, toolType, event.getActionIndex());
        }
    }

    private boolean sendTouchEventForPointer(View view, MotionEvent event, byte eventType, int pointerIndex) {
        float[] normalizedCoords = getStreamViewRelativeNormalizedXY(view, event, pointerIndex);
        float[] normalizedContactArea = getStreamViewNormalizedContactArea(event, pointerIndex);
        return conn.sendTouchEvent(eventType, event.getPointerId(pointerIndex),
                normalizedCoords[0], normalizedCoords[1],
                getPressureOrDistance(event, pointerIndex),
                normalizedContactArea[0], normalizedContactArea[1],
                getRotationDegrees(event, pointerIndex)) != MoonBridge.LI_ERR_UNSUPPORTED;
    }

    private boolean trySendTouchEvent(View view, MotionEvent event) {
        byte eventType = getLiTouchTypeFromEvent(event);
        if (eventType < 0) {
            return false;
        }

        if (event.getActionMasked() == MotionEvent.ACTION_MOVE) {
            // Move events may impact all active pointers
            for (int i = 0; i < event.getPointerCount(); i++) {
                if (!sendTouchEventForPointer(view, event, eventType, i)) {
                    return false;
                }
            }
            return true;
        }
        else if (event.getActionMasked() == MotionEvent.ACTION_CANCEL) {
            // Cancel impacts all active pointers
            return conn.sendTouchEvent(MoonBridge.LI_TOUCH_EVENT_CANCEL_ALL, 0,
                    0, 0, 0, 0, 0,
                    MoonBridge.LI_ROT_UNKNOWN) != MoonBridge.LI_ERR_UNSUPPORTED;
        }
        else {
            // Up, Down, and Hover events are specific to the action index
            return sendTouchEventForPointer(view, event, eventType, event.getActionIndex());
        }
    }

    // Returns true if the event was consumed
    // NB: View is only present if called from a view callback
    private boolean handleMotionEvent(View view, MotionEvent event) {
        // Pass through mouse/touch/joystick input if we're not grabbing
        if (!grabbedInput) {
            return false;
        }

        int eventSource = event.getSource();
        int deviceSources = event.getDevice() != null ? event.getDevice().getSources() : 0;
        if ((eventSource & InputDevice.SOURCE_CLASS_JOYSTICK) != 0) {
            if (controllerHandler.handleMotionEvent(event)) {
                return true;
            }
        }
        else if ((deviceSources & InputDevice.SOURCE_CLASS_JOYSTICK) != 0 && controllerHandler.tryHandleTouchpadEvent(event)) {
            return true;
        }
        else if ((eventSource & InputDevice.SOURCE_CLASS_POINTER) != 0 ||
                 (eventSource & InputDevice.SOURCE_CLASS_POSITION) != 0 ||
                 eventSource == InputDevice.SOURCE_MOUSE_RELATIVE)
        {
            // This case is for mice and non-finger touch devices
            if (eventSource == InputDevice.SOURCE_MOUSE ||
                    (eventSource & InputDevice.SOURCE_CLASS_POSITION) != 0 || // SOURCE_TOUCHPAD
                    eventSource == InputDevice.SOURCE_MOUSE_RELATIVE ||
                    (event.getPointerCount() >= 1 &&
                            (event.getToolType(0) == MotionEvent.TOOL_TYPE_MOUSE ||
                                    event.getToolType(0) == MotionEvent.TOOL_TYPE_STYLUS ||
                                    event.getToolType(0) == MotionEvent.TOOL_TYPE_ERASER)) ||
                    eventSource == 12290) // 12290 = Samsung DeX mode desktop mouse
            {
                if (touchCursorActive) { hideTouchPointer(); inputCaptureProvider.showCursor(); }
                int tool = event.getToolType(0);
                boolean stylus = tool == MotionEvent.TOOL_TYPE_STYLUS || tool == MotionEvent.TOOL_TYPE_ERASER;
                int buttonState = event.getButtonState();
                int changedButtons = buttonState ^ lastButtonState;

                // The DeX touchpad on the Fold 4 sends proper right click events using BUTTON_SECONDARY,
                // but doesn't send BUTTON_PRIMARY for a regular click. Instead it sends ACTION_DOWN/UP,
                // so we need to fix that up to look like a sane input event to process it correctly.
                if (eventSource == 12290) {
                    if (event.getActionMasked() == MotionEvent.ACTION_DOWN) {
                        buttonState |= MotionEvent.BUTTON_PRIMARY;
                    }
                    else if (event.getAction() == MotionEvent.ACTION_UP) {
                        buttonState &= ~MotionEvent.BUTTON_PRIMARY;
                    }
                    else {
                        // We may be faking the primary button down from a previous event,
                        // so be sure to add that bit back into the button state.
                        buttonState |= (lastButtonState & MotionEvent.BUTTON_PRIMARY);
                    }

                    changedButtons = buttonState ^ lastButtonState;
                }

                // Ignore mouse input if we're not capturing from our input source
                if (!inputCaptureProvider.isCapturingActive()) {
                    relativeMouseMotion.reset();
                    // We return true here because otherwise the events may end up causing
                    // Android to synthesize d-pad events.
                    return true;
                }

                // Always update the position before sending any button events. If we're
                // dealing with a stylus without hover support, our position might be
                // significantly different than before.
                if (inputCaptureProvider.eventHasRelativeMouseAxes(event)) {
                    if (event.getActionMasked() == MotionEvent.ACTION_MOVE ||
                            event.getActionMasked() == MotionEvent.ACTION_HOVER_MOVE) {
                        mouseInputStats.record(event.getHistorySize() > 0 ? event.getHistoricalEventTime(0) :
                                        event.getEventTime(), event.getEventTime(),
                                android.os.SystemClock.uptimeMillis(), event.getHistorySize());
                    }
                    relativeMouseMotion.update(event.getDeviceId(),
                            inputCaptureProvider.getRelativeAxisX(event),
                            inputCaptureProvider.getRelativeAxisY(event));
                    short deltaX = relativeMouseMotion.getX();
                    short deltaY = relativeMouseMotion.getY();

                    if (deltaX != 0 || deltaY != 0) {
                        viewportRelative(deltaX, deltaY, prefConfig.absoluteMouseMode || prefConfig.localCursor);
                        if (prefConfig.absoluteMouseMode || prefConfig.localCursor) {
                            // NB: view may be null, but we can unconditionally use streamView because we don't need to adjust
                            // relative axis deltas for the position of the streamView within the parent's coordinate system.
                            conn.sendMouseMoveAsMousePosition(deltaX, deltaY, (short)streamView.getWidth(), (short)streamView.getHeight());
                        }
                        else {
                            conn.sendMouseMove(deltaX, deltaY);
                        }
                    }
                }
                else if ((eventSource & InputDevice.SOURCE_CLASS_POSITION) != 0) {
                    // If this input device is not associated with the view itself (like a trackpad),
                    // we'll convert the device-specific coordinates to use to send the cursor position.
                    // This really isn't ideal but it's probably better than nothing.
                    //
                    // Trackpad on newer versions of Android (Oreo and later) should be caught by the
                    // relative axes case above. If we get here, we're on an older version that doesn't
                    // support pointer capture.
                    InputDevice device = event.getDevice();
                    if (device != null) {
                        InputDevice.MotionRange xRange = device.getMotionRange(MotionEvent.AXIS_X, eventSource);
                        InputDevice.MotionRange yRange = device.getMotionRange(MotionEvent.AXIS_Y, eventSource);

                        // All touchpads coordinate planes should start at (0, 0)
                        if (xRange != null && yRange != null && xRange.getMin() == 0 && yRange.getMin() == 0) {
                            int xMax = (int)xRange.getMax();
                            int yMax = (int)yRange.getMax();

                            // Touchpads must be smaller than (65535, 65535)
                            if (xMax <= Short.MAX_VALUE && yMax <= Short.MAX_VALUE) {
                                conn.sendMousePosition((short)event.getX(), (short)event.getY(),
                                                       (short)xMax, (short)yMax);
                            }
                        }
                    }
                }
                else if (view != null && trySendPenEvent(view, event)) {
                    // If our host supports pen events, send it directly
                    return true;
                }
                else if (view != null) {
                    // Otherwise send absolute position based on the view for SOURCE_CLASS_POINTER
                    updateMousePosition(view, event);
                }

                if (event.getActionMasked() == MotionEvent.ACTION_SCROLL) {
                    // Send the vertical scroll packet
                    conn.sendMouseHighResScroll((short)(event.getAxisValue(MotionEvent.AXIS_VSCROLL) * 120));
                    conn.sendMouseHighResHScroll((short)(event.getAxisValue(MotionEvent.AXIS_HSCROLL) * 120));
                }

                if ((changedButtons & MotionEvent.BUTTON_PRIMARY) != 0) {
                    if ((buttonState & MotionEvent.BUTTON_PRIMARY) != 0) {
                        if (inputHints != null) inputHints.cancelTap();
                        mousePressedAt = event.getEventTime();
                        mousePressedX = event.getRawX(); mousePressedY = event.getRawY();
                        conn.sendMouseButtonDown(MouseButtonPacket.BUTTON_LEFT);
                    }
                    else {
                        conn.sendMouseButtonUp(MouseButtonPacket.BUTTON_LEFT);
                        if (stylus && event.getEventTime() - mousePressedAt < 500 &&
                                Math.hypot(event.getRawX() - mousePressedX, event.getRawY() - mousePressedY) < dpToPixels(12)) onRemoteTap();
                    }
                }

                // Mouse secondary or stylus primary is right click (stylus down is left click)
                if ((changedButtons & (MotionEvent.BUTTON_SECONDARY | MotionEvent.BUTTON_STYLUS_PRIMARY)) != 0) {
                    if ((buttonState & (MotionEvent.BUTTON_SECONDARY | MotionEvent.BUTTON_STYLUS_PRIMARY)) != 0) {
                        conn.sendMouseButtonDown(MouseButtonPacket.BUTTON_RIGHT);
                    }
                    else {
                        conn.sendMouseButtonUp(MouseButtonPacket.BUTTON_RIGHT);
                    }
                }

                // Mouse tertiary or stylus secondary is middle click
                if ((changedButtons & (MotionEvent.BUTTON_TERTIARY | MotionEvent.BUTTON_STYLUS_SECONDARY)) != 0) {
                    if ((buttonState & (MotionEvent.BUTTON_TERTIARY | MotionEvent.BUTTON_STYLUS_SECONDARY)) != 0) {
                        conn.sendMouseButtonDown(MouseButtonPacket.BUTTON_MIDDLE);
                    }
                    else {
                        conn.sendMouseButtonUp(MouseButtonPacket.BUTTON_MIDDLE);
                    }
                }

                if (prefConfig.mouseNavButtons) {
                    if ((changedButtons & MotionEvent.BUTTON_BACK) != 0) {
                        if ((buttonState & MotionEvent.BUTTON_BACK) != 0) {
                            conn.sendMouseButtonDown(MouseButtonPacket.BUTTON_X1);
                        }
                        else {
                            conn.sendMouseButtonUp(MouseButtonPacket.BUTTON_X1);
                        }
                    }

                    if ((changedButtons & MotionEvent.BUTTON_FORWARD) != 0) {
                        if ((buttonState & MotionEvent.BUTTON_FORWARD) != 0) {
                            conn.sendMouseButtonDown(MouseButtonPacket.BUTTON_X2);
                        }
                        else {
                            conn.sendMouseButtonUp(MouseButtonPacket.BUTTON_X2);
                        }
                    }
                }

                // Handle stylus presses
                if (event.getPointerCount() == 1 && event.getActionIndex() == 0) {
                    if (event.getActionMasked() == MotionEvent.ACTION_DOWN) {
                        if (event.getToolType(0) == MotionEvent.TOOL_TYPE_STYLUS) {
                            lastAbsTouchDownTime = event.getEventTime();
                            lastAbsTouchDownX = event.getX(0);
                            lastAbsTouchDownY = event.getY(0);

                            // Stylus is left click
                            conn.sendMouseButtonDown(MouseButtonPacket.BUTTON_LEFT);
                        } else if (event.getToolType(0) == MotionEvent.TOOL_TYPE_ERASER) {
                            lastAbsTouchDownTime = event.getEventTime();
                            lastAbsTouchDownX = event.getX(0);
                            lastAbsTouchDownY = event.getY(0);

                            // Eraser is right click
                            conn.sendMouseButtonDown(MouseButtonPacket.BUTTON_RIGHT);
                        }
                    }
                    else if (event.getActionMasked() == MotionEvent.ACTION_UP || event.getActionMasked() == MotionEvent.ACTION_CANCEL) {
                        if (event.getToolType(0) == MotionEvent.TOOL_TYPE_STYLUS) {
                            lastAbsTouchUpTime = event.getEventTime();
                            lastAbsTouchUpX = event.getX(0);
                            lastAbsTouchUpY = event.getY(0);

                            // Stylus is left click
                            conn.sendMouseButtonUp(MouseButtonPacket.BUTTON_LEFT);
                        } else if (event.getToolType(0) == MotionEvent.TOOL_TYPE_ERASER) {
                            lastAbsTouchUpTime = event.getEventTime();
                            lastAbsTouchUpX = event.getX(0);
                            lastAbsTouchUpY = event.getY(0);

                            // Eraser is right click
                            conn.sendMouseButtonUp(MouseButtonPacket.BUTTON_RIGHT);
                        }
                    }
                }

                lastButtonState = buttonState;
            }
            // This case is for fingers
            else
            {
                if (virtualController != null &&
                        (virtualController.getControllerMode() == VirtualController.ControllerMode.MoveButtons ||
                         virtualController.getControllerMode() == VirtualController.ControllerMode.ResizeButtons)) {
                    // Ignore presses when the virtual controller is being configured
                    return true;
                }

                // If this is the parent view, we'll offset our coordinates to appear as if they
                // are relative to the StreamView like our StreamView touch events are.
                float xOffset, yOffset;
                if (view != streamView && !prefConfig.touchscreenTrackpad) {
                    xOffset = -streamView.getX();
                    yOffset = -streamView.getY();
                }
                else {
                    xOffset = 0.f;
                    yOffset = 0.f;
                }

                int actionIndex = event.getActionIndex();

                int eventX = (int)(event.getX(actionIndex) + xOffset);
                int eventY = (int)(event.getY(actionIndex) + yOffset);

                // TODO: Re-enable native touch when have a better solution for handling
                // cancelled touches from Android system gestures.
                /*if (!prefConfig.touchscreenTrackpad && trySendTouchEvent(view, event)) {
                    // If this host supports touch events and absolute touch is enabled,
                    // send it directly as a touch event.
                    return true;
                }*/

                TouchContext context = getTouchContext(actionIndex);
                if (context == null) {
                    return false;
                }

                switch (event.getActionMasked())
                {
                case MotionEvent.ACTION_POINTER_DOWN:
                case MotionEvent.ACTION_DOWN:
                    for (TouchContext touchContext : touchContextMap) {
                        touchContext.setPointerCount(event.getPointerCount());
                    }
                    context.touchDownEvent(eventX, eventY, event.getEventTime(), true);
                    break;
                case MotionEvent.ACTION_POINTER_UP:
                case MotionEvent.ACTION_UP:
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU && (event.getFlags() & MotionEvent.FLAG_CANCELED) != 0) {
                        context.cancelTouch();
                    }
                    else {
                        context.touchUpEvent(eventX, eventY, event.getEventTime());
                    }

                    for (TouchContext touchContext : touchContextMap) {
                        touchContext.setPointerCount(event.getPointerCount() - 1);
                    }
                    if (actionIndex == 0 && event.getPointerCount() > 1 && !context.isCancelled()) {
                        // The original secondary touch now becomes primary
                        context.touchDownEvent(
                                (int)(event.getX(1) + xOffset),
                                (int)(event.getY(1) + yOffset),
                                event.getEventTime(), false);
                    }
                    break;
                case MotionEvent.ACTION_MOVE:
                    // ACTION_MOVE is special because it always has actionIndex == 0
                    // We'll call the move handlers for all indexes manually
                    touchInputStats.record(event.getHistorySize() > 0 ? event.getHistoricalEventTime(0) :
                                    event.getEventTime(), event.getEventTime(),
                            android.os.SystemClock.uptimeMillis(), event.getHistorySize());

                    // First process the historical events
                    for (int i = 0; i < event.getHistorySize(); i++) {
                        for (TouchContext aTouchContextMap : touchContextMap) {
                            if (aTouchContextMap.getActionIndex() < event.getPointerCount())
                            {
                                aTouchContextMap.touchMoveEvent(
                                        (int)(event.getHistoricalX(aTouchContextMap.getActionIndex(), i) + xOffset),
                                        (int)(event.getHistoricalY(aTouchContextMap.getActionIndex(), i) + yOffset),
                                        event.getHistoricalEventTime(i));
                            }
                        }
                    }

                    // Now process the current values
                    for (TouchContext aTouchContextMap : touchContextMap) {
                        if (aTouchContextMap.getActionIndex() < event.getPointerCount())
                        {
                            aTouchContextMap.touchMoveEvent(
                                    (int)(event.getX(aTouchContextMap.getActionIndex()) + xOffset),
                                    (int)(event.getY(aTouchContextMap.getActionIndex()) + yOffset),
                                    event.getEventTime());
                        }
                    }
                    break;
                case MotionEvent.ACTION_CANCEL:
                    for (TouchContext aTouchContext : touchContextMap) {
                        aTouchContext.cancelTouch();
                        aTouchContext.setPointerCount(0);
                    }
                    break;
                default:
                    return false;
                }
            }

            // Handled a known source
            return true;
        }

        // Unknown class
        return false;
    }

    @Override
    public boolean onGenericMotionEvent(MotionEvent event) {
        if (handleStreamOverlayMotionNavigation(event)) return true;
        return handleMotionEvent(null, event) || super.onGenericMotionEvent(event);

    }

    private void updateMousePosition(View touchedView, MotionEvent event) {
        // X and Y are already relative to the provided view object
        float eventX, eventY;

        // For our StreamView itself, we can use the coordinates unmodified.
        if (touchedView == streamView) {
            eventX = event.getX(0);
            eventY = event.getY(0);
        }
        else {
            // For the containing background view, we must subtract the origin
            // of the StreamView to get video-relative coordinates.
            eventX = event.getX(0) - streamView.getX();
            eventY = event.getY(0) - streamView.getY();
        }

        if (event.getPointerCount() == 1 && event.getActionIndex() == 0 &&
                (event.getToolType(0) == MotionEvent.TOOL_TYPE_ERASER ||
                event.getToolType(0) == MotionEvent.TOOL_TYPE_STYLUS))
        {
            switch (event.getActionMasked()) {
                case MotionEvent.ACTION_DOWN:
                case MotionEvent.ACTION_HOVER_ENTER:
                case MotionEvent.ACTION_HOVER_EXIT:
                case MotionEvent.ACTION_HOVER_MOVE:
                    if (event.getEventTime() - lastAbsTouchUpTime <= STYLUS_UP_DEAD_ZONE_DELAY &&
                            Math.sqrt(Math.pow(eventX - lastAbsTouchUpX, 2) + Math.pow(eventY - lastAbsTouchUpY, 2)) <= STYLUS_UP_DEAD_ZONE_RADIUS) {
                        // Enforce a small deadzone between touch up and hover or touch down to allow more precise double-clicking
                        return;
                    }
                    break;

                case MotionEvent.ACTION_MOVE:
                case MotionEvent.ACTION_UP:
                    if (event.getEventTime() - lastAbsTouchDownTime <= STYLUS_DOWN_DEAD_ZONE_DELAY &&
                            Math.sqrt(Math.pow(eventX - lastAbsTouchDownX, 2) + Math.pow(eventY - lastAbsTouchDownY, 2)) <= STYLUS_DOWN_DEAD_ZONE_RADIUS) {
                        // Enforce a small deadzone between touch down and move or touch up to allow more precise double-clicking
                        return;
                    }
                    break;
            }
        }

        // We may get values slightly outside our view region on ACTION_HOVER_ENTER and ACTION_HOVER_EXIT.
        // Normalize these to the view size. We can't just drop them because we won't always get an event
        // right at the boundary of the view, so dropping them would result in our cursor never really
        // reaching the sides of the screen.
        eventX = Math.min(Math.max(eventX, 0), streamView.getWidth());
        eventY = Math.min(Math.max(eventY, 0), streamView.getHeight());

        viewportAbsolute((int)eventX, (int)eventY);
        conn.sendMousePosition((short)eventX, (short)eventY, (short)streamView.getWidth(), (short)streamView.getHeight());
    }

    @Override
    public boolean onGenericMotion(View view, MotionEvent event) {
        // A listener attached directly to StreamView runs before Activity.onGenericMotionEvent().
        // Handle overlay HAT navigation here before ControllerHandler consumes the event.
        if (handleStreamOverlayMotionNavigation(event)) return true;
        return handleMotionEvent(view, event);
    }

    @SuppressLint("ClickableViewAccessibility")
    @Override
    public boolean onTouch(View view, MotionEvent event) {
        if (event.getAction() == MotionEvent.ACTION_DOWN) {
            // Tell the OS not to buffer input events for us
            //
            // NB: This is still needed even when we call the newer requestUnbufferedDispatch()!
            view.requestUnbufferedDispatch(event);


        }

        if (handlePinch(view, event)) return true;
        if (event.getToolType(0) == MotionEvent.TOOL_TYPE_FINGER &&
                (viewport.scale != 1f || viewport.x != 0f || viewport.y != 0f)) {
            // The trackpad needs stable physical deltas while the viewport pans. Direct
            // touches (including their history) must map back into the video instead.
            MotionEvent mapped = MotionEvent.obtain(event);
            try {
                if (prefConfig.touchscreenTrackpad && view == streamView) {
                    mapped.transform(streamView.getMatrix());
                    mapped.offsetLocation(streamView.getLeft(), streamView.getTop());
                } else if (!prefConfig.touchscreenTrackpad && view != streamView) {
                    mapped.offsetLocation(view.getX()-streamView.getX(), view.getY()-streamView.getY());
                    android.graphics.Matrix inverse = new android.graphics.Matrix();
                    inverse.setScale(1f/viewport.scale, 1f/viewport.scale);
                    mapped.transform(inverse);
                    view = streamView;
                }
                return handleMotionEvent(view, mapped);
            } finally { mapped.recycle(); }
        }
        return handleMotionEvent(view, event);
    }

    @Override
    public boolean dispatchTouchEvent(MotionEvent event) {
        int action = event.getActionMasked();
        if (action == MotionEvent.ACTION_DOWN) {
            if (inputHints != null) inputHints.cancelTap();
            consumeOverlayGesture = false;
        }
        if (consumeOverlayGesture) {
            if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) consumeOverlayGesture = false;
            return true;
        }
        if (action == MotionEvent.ACTION_DOWN) {
            boolean openRight = !isHidingOverlays && containsRawPoint(shortcutRailTrigger, event.getRawX(), event.getRawY());
            boolean openLeft = !isHidingOverlays && containsRawPoint(streamMenuHandle, event.getRawX(), event.getRawY());
            if (openRight) {
                setShortcutRailOpen(!shortcutRailOpen, true);
            } else if (openLeft) {
                setStreamMenuOpen(!streamMenuOpen, true);
            } else if (streamMenuOpen && containsRawPoint(findViewById(R.id.quickStreamKeyboard), event.getRawX(), event.getRawY())) {
                // The visible dock remains actionable even while the opposite menu is open.
                setStreamMenuOpen(false, false);
                return super.dispatchTouchEvent(event);
            } else if (shortcutRailOpen && isTouchOutside(event, shortcutRail, shortcutRailHandle)) {
                releaseActiveShortcutRailChord();
                setShortcutRailOpen(false, true);
            } else if (streamMenuOpen && isTouchOutside(event, streamMenuPanel, streamMenuHandle)) {
                setStreamMenuOpen(false, true);
            } else {
                return super.dispatchTouchEvent(event);
            }
            if (!streamMenuOpen && !shortcutRailOpen) streamView.requestFocus();
            consumeOverlayGesture = true;
            return true;
        }
        return super.dispatchTouchEvent(event);
    }

    private static boolean isTouchOutside(MotionEvent event, View panel, View handle) {
        return !containsRawPoint(panel, event.getRawX(), event.getRawY()) &&
                !containsRawPoint(handle, event.getRawX(), event.getRawY());
    }

    private static boolean containsRawPoint(View view, float rawX, float rawY) {
        if (view == null || !view.isShown()) return false;
        int[] location = new int[2];
        view.getLocationOnScreen(location);
        return rawX >= location[0] && rawX < location[0] + view.getWidth() &&
                rawY >= location[1] && rawY < location[1] + view.getHeight();
    }

    @Override
    public void stageStarting(final String stage) {
        if (connectionStartedAt == 0) connectionStartedAt = SystemClock.elapsedRealtime();
        stageStartedAt = SystemClock.elapsedRealtime();
        LimeLog.info("PiuLink connection stage starting: " + stage);
        runOnUiThread(new Runnable() {
            @Override
            public void run() {
                if (spinner != null) {
                    spinner.setMessage(getString(R.string.connection_progress_detail,
                            getString(connectionRouteLabel), stage));
                }
            }
        });
    }

    @Override
    public void stageComplete(String stage) {
        LimeLog.info("PiuLink connection stage completed: " + stage + " in " +
                (SystemClock.elapsedRealtime() - stageStartedAt) + " ms");
    }

    private void stopConnection() {
        stopConnection(null);
    }

    private void stopConnection(Runnable afterStopped) {
        stopConnection(afterStopped, false);
    }

    private boolean leavingStream;

    private static int inputSources(KeyEvent event) {
        InputDevice device = event.getDevice();
        return event.getSource() | (device == null ? 0 : device.getSources());
    }

    private boolean dispatchTvStreamKey(KeyEvent event) {
        int code = event.getKeyCode();
        boolean down = event.getAction() == KeyEvent.ACTION_DOWN;
        boolean up = event.getAction() == KeyEvent.ACTION_UP;
        if (tvKeys.ownsFollowup(event.getDeviceId(), code, event.getDownTime(), up)) return true;
        if (!connected || leavingStream || (!down && !up)) return false;
        int sources = inputSources(event);
        boolean east = TvStreamKeys.east(code, event.getScanCode(), sources);
        boolean overlay = streamMenuOpen || shortcutRailOpen;
        if (!overlay && east) {
            if (canSendRemoteText()) {
                KeyEvent button = code == KeyEvent.KEYCODE_BUTTON_B ? event : new KeyEvent(
                        event.getDownTime(), event.getEventTime(), event.getAction(), KeyEvent.KEYCODE_BUTTON_B,
                        event.getRepeatCount(), event.getMetaState(), event.getDeviceId(), event.getScanCode(),
                        event.getFlags(), event.getSource());
                if (down) controllerHandler.handleButtonDown(button);
                else controllerHandler.handleButtonUp(button);
            }
            return true;
        }
        if (!overlay && code == KeyEvent.KEYCODE_BACK && !TvStreamKeys.controller(sources)
                && !event.isFromSource(InputDevice.SOURCE_MOUSE)
                && !event.isFromSource(InputDevice.SOURCE_MOUSE_RELATIVE)) {
            if (up && !event.isCanceled()) disconnectFromStreamMenu();
            return true;
        }
        boolean navigation = code >= KeyEvent.KEYCODE_DPAD_UP && code <= KeyEvent.KEYCODE_DPAD_CENTER;
        boolean activation = code == KeyEvent.KEYCODE_BUTTON_A || code == KeyEvent.KEYCODE_ENTER
                || code == KeyEvent.KEYCODE_NUMPAD_ENTER;
        if (down && event.getRepeatCount() == 0 && overlay &&
                (east || code == KeyEvent.KEYCODE_BACK || activation || navigation)) {
            tvKeys.ownDown(event.getDeviceId(), code, event.getDownTime());
        }
        return false;
    }

    private boolean handleTvMenuKey(KeyEvent event) {
        if (!television || event.getKeyCode() != KeyEvent.KEYCODE_MENU ||
                TvStreamKeys.controller(inputSources(event)) || !connected || leavingStream) return false;
        if (event.getAction() == KeyEvent.ACTION_DOWN && event.getRepeatCount() == 0) {
            if (shortcutRailOpen) {
                releaseActiveShortcutRailChord();
                setShortcutRailOpen(false, false);
            }
            setStreamMenuOpen(!streamMenuOpen, true);
            if (!streamMenuOpen) streamView.requestFocus();
        }
        return true;
    }

    @Override
    public void onBackPressed() {
        if (pcKeyboardVisible()) {
            hidePcKeyboard();
            return;
        }
        if (streamMenuOpen) {
            setStreamMenuOpen(false, true);
            streamView.requestFocus();
            return;
        }
        if (shortcutRailOpen) {
            releaseActiveShortcutRailChord();
            setShortcutRailOpen(false, true);
            streamView.requestFocus();
            return;
        }
        if (television && connected && !leavingStream) {
            disconnectFromStreamMenu();
            return;
        }
        if (!television && connected && !leavingStream) {
            confirmLeaveStream();
            return;
        }
        // Cleanup may already be running or stalled. It must never keep the stream Activity
        // visible after the user explicitly asks to leave.
        if (leavingStream) {
            LimeLog.info("Back/B received while cleanup is active; forcing Activity finish");
            finish();
            return;
        }
        leavingStream = true;
        if (connecting || connected) {
            displayedFailureDialog = true;
            reconnectHandler.removeCallbacksAndMessages(null);
            setInputGrabState(false);
            Toast.makeText(this, "正在断开串流…", Toast.LENGTH_SHORT).show();
            LimeLog.info("Leaving stream with Back/B; finishing Activity before connection cleanup");
            stopConnection(null, !television);
            finish();
        } else {
            finish();
        }
    }

    private void stopConnection(Runnable afterStopped, boolean endSession) {
        stopConnection(afterStopped, endSession, true);
    }

    private void stopConnection(Runnable afterStopped, boolean endSession, boolean reuseDisplayLease) {
        runOnUiThread(this::stopRemoteMicrophone);
        if (connecting || connected) {
            final boolean quitOwnedSession = endSession;
            final String hostUuid = getIntent().getStringExtra(EXTRA_PC_UUID);
            restoreHostCursorCapture();
            releaseForwardedKeys();
            if (streamView != null) streamView.invalidateInputSession();
            connecting = connected = false;
            runOnUiThread(() -> { syncKeyboardOwner(); updateInputHints(); });
            autoBitrateHandler.removeCallbacks(contentAdaptiveControlRetry);
            updatePipAutoEnter();

            controllerHandler.stop();

            // Update GameManager state to indicate we're no longer in game
            UiHelper.notifyStreamEnded(this);

            // Stop may take a few hundred ms to do some network I/O to tell
            // the server we're going away and clean up. Let it run in a separate
            // thread to keep things smooth for the UI. Inside moonlight-common,
            // we prevent another thread from starting a connection before and
            // during the process of stopping this one.
            new Thread() {
                public void run() {
                    boolean switching = quitOwnedSession && afterStopped != null;
                    boolean handoff = switching && reuseDisplayLease && com.limelight.piulink.MonitorSelection.beginSwitch(
                            Game.this, getIntent().getStringExtra(EXTRA_HOST), getIntent().getStringExtra(EXTRA_DISPLAY_PREPARATION));
                    conn.stop(quitOwnedSession);
                    if (switching && !handoff) {
                        // A user-confirmed switch has already quit the session. Release its lease now
                        // so the next preparation need not wait for the abandoned-stream grace period.
                        com.limelight.piulink.MonitorSelection.release(Game.this, getIntent().getStringExtra(EXTRA_HOST),
                                getIntent().getStringExtra(EXTRA_DISPLAY_PREPARATION));
                    }
                    if (quitOwnedSession && hostUuid != null) {
                        // The library can resume while the Host is still processing our quit.
                        runOnUiThread(() -> ((PiuLinkApplication) getApplication()).refreshRunningAppForHost(hostUuid));
                    }
                    if (afterStopped != null) runOnUiThread(afterStopped);
                }
            }.start();
        } else if (afterStopped != null) {
            runOnUiThread(afterStopped);
        }
    }

    @Override
    public void launchFailed(String appName, Exception failure) {
        int code = failure instanceof com.limelight.nvstream.http.HostHttpResponseException
                ? ((com.limelight.nvstream.http.HostHttpResponseException) failure).getErrorCode() : 0;
        String reason = DiagnosticReport.connectionReason(failure);
        DiagnosticReport.connection(this, "stream", reason, code);
        int detail = switch (reason) {
            case "rejected" -> R.string.stream_launch_rejected;
            case "unreachable" -> R.string.stream_launch_disconnected;
            case "timeout" -> R.string.stream_launch_timeout;
            case "dns" -> R.string.error_unknown_host;
            case "tls" -> R.string.stream_launch_tls;
            default -> R.string.stream_launch_unconfirmed;
        };
        showStageFailure(appName, 0, code, getString(detail));
    }

    @Override
    public void stageFailed(final String stage, final int portFlags, final int errorCode) {
        DiagnosticReport.connection(this, DiagnosticReport.streamStage(stage), "protocol", errorCode);
        showStageFailure(stage, portFlags, errorCode, null);
    }

    private void showStageFailure(String stage, int portFlags, int errorCode, String detail) {
        // Perform a connection test if the failure could be due to a blocked port
        // This does network I/O, so don't do it on the main thread.
        final boolean privatePeerPath = NetHelper.isActiveNetworkVpn(this) ||
                NetHelper.isPrivateHostAddress(getIntent().getStringExtra(EXTRA_HOST));
        final int portTestResult = privatePeerPath || portFlags == 0
                ? MoonBridge.ML_TEST_RESULT_INCONCLUSIVE
                : MoonBridge.testClientConnectivity(ServerHelper.CONNECTION_TEST_SERVER, 443, portFlags);

        runOnUiThread(new Runnable() {
            @Override
            public void run() {
                if (spinner != null) {
                    spinner.dismiss();
                    spinner = null;
                }

                if (!displayedFailureDialog) {
                    displayedFailureDialog = true;
                    LimeLog.severe(stage + " failed: " + errorCode);

                    if (television && privatePeerPath && errorCode == -1 && "RTSP handshake".equals(stage)) {
                        int priorAttempts = getIntent().getIntExtra(EXTRA_P2P_RECONNECT_ATTEMPT, 0);
                        showTvReconnect(priorAttempts == 0, R.string.tv_handshake_retry);
                        return;
                    }

                    // If video initialization failed and the surface is still valid, display extra information for the user
                    if (stage.contains("video") && streamView.getHolder().getSurface().isValid()) {
                        Toast.makeText(Game.this, getResources().getText(R.string.video_decoder_init_failed), Toast.LENGTH_LONG).show();
                    }

                    String dialogText = getString(R.string.conn_error_msg) + " " + stage;
                    if (errorCode != 0) dialogText += " (" + getString(R.string.error_code_prefix) + " " + errorCode + ")";
                    if (detail != null) dialogText += "\n\n" + detail;

                    if (portFlags != 0) {
                        dialogText += "\n\n" + getResources().getString(R.string.check_ports_msg) + "\n" +
                                MoonBridge.stringifyPortFlags(portFlags, "\n");
                    }

                    if (portTestResult != MoonBridge.ML_TEST_RESULT_INCONCLUSIVE && portTestResult != 0)  {
                        dialogText += "\n\n" + getResources().getString(R.string.nettest_text_blocked);
                    }

                    Dialog.displayDialog(Game.this, R.string.conn_error_title, dialogText, true);
                }
            }
        });
    }

    @Override
    public void connectionTerminated(final int errorCode) {
        if (errorCode != 0) DiagnosticReport.connection(this, "ended", "protocol", errorCode);
        runOnUiThread(this::stopRemoteMicrophone);
        autoBitrateHandler.removeCallbacks(autoBitrateStableSample);
        autoBitrateHandler.removeCallbacks(contentAdaptiveControlRetry);

        // Perform a connection test if the failure could be due to a blocked port
        // This does network I/O, so don't do it on the main thread.
        final int portFlags = MoonBridge.getPortFlagsFromTerminationErrorCode(errorCode);
        final boolean privatePeerPath = NetHelper.isActiveNetworkVpn(this) ||
                NetHelper.isPrivateHostAddress(getIntent().getStringExtra(EXTRA_HOST));
        // Public port tests don't diagnose an encrypted tailnet path and can delay recovery.
        final int portTestResult = privatePeerPath
                ? MoonBridge.ML_TEST_RESULT_INCONCLUSIVE
                : MoonBridge.testClientConnectivity(ServerHelper.CONNECTION_TEST_SERVER,443, portFlags);

        runOnUiThread(new Runnable() {
            @Override
            public void run() {
                // Let the display go to sleep now
                getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);

                // Stop processing controller input
                controllerHandler.stop();

                // Ungrab input
                setInputGrabState(false);

                if (!displayedFailureDialog) {
                    int reconnectAttempt = getIntent().getIntExtra(EXTRA_P2P_RECONNECT_ATTEMPT, 0);
                    boolean exiting = isFinishing() || leavingStream || streamPageStopped;
                    boolean automatic = P2pReconnectPolicy.shouldRetry(errorCode, privatePeerPath, reconnectAttempt, exiting);
                    if (television && (automatic || P2pReconnectPolicy.offerManualTvRetry(errorCode, privatePeerPath, reconnectAttempt, exiting))) {
                        displayedFailureDialog = true;
                        LimeLog.warning("TV stream interrupted: " + errorCode + ", automatic retry=" + automatic);
                        showTvReconnect(automatic, R.string.tv_network_timeout);
                        return;
                    }
                    if (automatic) {
                        displayedFailureDialog = true;
                        LimeLog.warning("Transient P2P termination " + errorCode +
                                "; reconnecting once after path roaming");
                        Toast.makeText(Game.this, R.string.p2p_reconnecting, Toast.LENGTH_SHORT).show();
                        stopConnection(() -> reconnectHandler.postDelayed(
                                () -> prepareReplacementStream(reconnectAttempt + 1), P2P_RECONNECT_DELAY_MS));
                        return;
                    }

                    displayedFailureDialog = true;
                    LimeLog.severe("Connection terminated: " + errorCode);
                    stopConnection();

                    // Display the error dialog if it was an unexpected termination.
                    // Otherwise, just finish the activity immediately.
                    if (errorCode != MoonBridge.ML_ERROR_GRACEFUL_TERMINATION) {
                        String message;

                        if (portTestResult != MoonBridge.ML_TEST_RESULT_INCONCLUSIVE && portTestResult != 0) {
                            // If we got a blocked result, that supersedes any other error message
                            message = getResources().getString(R.string.nettest_text_blocked);
                        }
                        else {
                            switch (errorCode) {
                                case MoonBridge.ML_ERROR_NO_VIDEO_TRAFFIC:
                                    message = getResources().getString(R.string.no_video_received_error);
                                    break;

                                case MoonBridge.ML_ERROR_NO_VIDEO_FRAME:
                                    message = getResources().getString(R.string.no_frame_received_error);
                                    break;

                                case MoonBridge.ML_ERROR_UNEXPECTED_EARLY_TERMINATION:
                                case MoonBridge.ML_ERROR_PROTECTED_CONTENT:
                                    message = getResources().getString(R.string.early_termination_error);
                                    break;

                                case MoonBridge.ML_ERROR_FRAME_CONVERSION:
                                    message = getResources().getString(R.string.frame_conversion_error);
                                    break;

                                default:
                                    String errorCodeString;
                                    // We'll assume large errors are hex values
                                    if (Math.abs(errorCode) > 1000) {
                                        errorCodeString = Integer.toHexString(errorCode);
                                    }
                                    else {
                                        errorCodeString = Integer.toString(errorCode);
                                    }
                                    message = getResources().getString(R.string.conn_terminated_msg) + "\n\n" +
                                            getResources().getString(R.string.error_code_prefix) + " " + errorCodeString;
                                    break;
                            }
                        }

                        if (portFlags != 0) {
                            message += "\n\n" + getResources().getString(R.string.check_ports_msg) + "\n" +
                                    MoonBridge.stringifyPortFlags(portFlags, "\n");
                        }

                        Dialog.displayDialog(Game.this, R.string.conn_terminated_title,
                                message, true);
                    }
                    else {
                        finish();
                    }
                }
            }
        });
    }

    @Override
    public void connectionStatusUpdate(final int connectionStatus) {
        runOnUiThread(() -> {
            lastConnectionStatus = connectionStatus;
            updateConnectionWarning();
        });
    }

    private void updateConnectionWarning() {
        if (notificationOverlayView == null) return;
        if (prefConfig.disableWarnings || lastConnectionStatus == MoonBridge.CONN_STATUS_OKAY) {
            requestedNotificationOverlayVisibility = View.GONE;
        } else if (lastConnectionStatus == MoonBridge.CONN_STATUS_POOR) {
            if (autoBitrateSession != null && conn != null && conn.getAppliedLiveBitrate() > 0) {
                notificationOverlayView.setText(R.string.auto_bitrate_poor_network);
            } else {
                notificationOverlayView.setText(prefConfig.bitrate > 5000
                        ? R.string.slow_connection_msg : R.string.poor_connection_msg);
            }
            requestedNotificationOverlayVisibility = View.VISIBLE;
        }
        if (!isHidingOverlays) notificationOverlayView.setVisibility(requestedNotificationOverlayVisibility);
    }

    @Override
    public void connectionStarted() {
        String peer = com.limelight.piulink.access.DeviceAccessFlow.pinnedKey(this, getIntent().getStringExtra(EXTRA_PC_UUID));
        String label = (pcName == null ? "PiuLink" : pcName) + (peer == null ? "" : " · " + peer.substring(0, Math.min(12, peer.length())));
        String method = com.limelight.piulink.access.DeviceAccessFlow.sessionMethod(getIntent().getStringExtra(EXTRA_PC_UUID));
        int methodLabel = "trusted".equals(method) ? R.string.device_trusted_session : "once".equals(method) ?
                R.string.device_once_session : "password".equals(method) ? R.string.device_password_session : 0;
        String connection = methodLabel == 0 ? label : label + " · " + getString(methodLabel);
        LimeLog.info("PiuLink stream connected in " +
                (connectionStartedAt == 0 ? 0 : SystemClock.elapsedRealtime() - connectionStartedAt) + " ms");
        runOnUiThread(new Runnable() {
            @Override
            public void run() {
                // A late handshake must not resurrect a stream after Home/lock/exit.
                if (streamPageStopped || isFinishing() || isDestroyed()) {
                    if (connecting && conn != null) {
                        stopConnection(null, !television);
                    }
                    return;
                }
                connected = true; syncKeyboardOwner();
                attachStreamDisplayControls();
                MonitorSelection.syncSavedSessionDisplay(Game.this,
                        getIntent().getStringExtra(EXTRA_PC_UUID),
                        getIntent().getStringExtra(EXTRA_HOST),
                        getIntent().getBooleanExtra(EXTRA_SUPER_SCREEN, false),
                        getIntent().getStringExtra(EXTRA_DISPLAY_PREPARATION),
                        (w, h) -> {
                            onVideoSizeRendered(w, h);
                            onLiveCaptureChanged(w, h);
                        });
                if (spinner != null && !firstVideoFrameRendered)
                    spinner.setMessage(getString(R.string.connection_waiting_first_frame));
                com.limelight.utils.ReminderNotifications.show(Game.this, R.string.reminder_stream_connected,
                        getText(R.string.reminder_stream_connected),
                        connection + "\n" + getString(R.string.device_connection_warning), false);

                if (television) TvLastSession.connected(Game.this, getIntent());
                hostMicrophoneSupported = null;
                microphoneStatusChecked = false;
                updateInputHints();
                updateMicControls();
                streamConnectedAtMs = SystemClock.elapsedRealtime();
                videoReceiveWindow.reset();
                videoStallReported = false;
                connecting = false;
                contentAdaptiveAttempts = 0;
                contentAdaptiveControlTimedOut = false;
                autoBitrateHandler.removeCallbacks(contentAdaptiveControlRetry);
                autoBitrateHandler.post(contentAdaptiveControlRetry);
                updatePipAutoEnter();
                // A recovered stream that remains stable earns one future roaming retry.
                reconnectHandler.postDelayed(() -> getIntent().putExtra(
                        EXTRA_P2P_RECONNECT_ATTEMPT, 0), P2P_RECONNECT_RESET_MS);

                if (autoBitrateSession != null) {
                    autoBitrateHandler.removeCallbacks(autoBitrateStableSample);
                    autoBitrateHandler.postDelayed(
                            autoBitrateStableSample,
                            5_000);
                }

                // Hide the mouse cursor now after a short delay.
                // Doing it before dismissing the spinner seems to be undone
                // when the spinner gets displayed. On Android Q, even now
                // is too early to capture. We will delay a second to allow
                // the spinner to dismiss before capturing.
                Handler h = new Handler();
                h.postDelayed(new Runnable() {
                    @Override
                    public void run() {
                        if (!connected || streamPageStopped || isFinishing() || isDestroyed()) return;
                        setInputGrabState(true);
                        updateLocalCursor(prefConfig.localCursor);
                        // The Host has already selected the stable Sunshine device ID before
                        // this connection. Replaying a numeric F-key shortcut here can target a
                        // different display after Sunshine restarts and reorders its inventory.
                    }
                }, 500);

                // Keep the display on
                getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);

                // Update GameManager state to indicate we're in game
                UiHelper.notifyStreamConnected(Game.this);

                hideSystemUi(1000);
            }
        });

        // Report this shortcut being used (off the main thread to prevent ANRs)
        ComputerDetails computer = new ComputerDetails();
        computer.name = pcName;
        computer.uuid = Game.this.getIntent().getStringExtra(EXTRA_PC_UUID);
        ShortcutHelper shortcutHelper = new ShortcutHelper(this);
        shortcutHelper.reportComputerShortcutUsed(computer);
        if (appName != null) {
            // This may be null if launched from the "Resume Session" PC context menu item
            shortcutHelper.reportGameLaunched(computer, app);
        }
    }

    @Override
    public void displayMessage(final String message) {
        runOnUiThread(new Runnable() {
            @Override
            public void run() {
                Toast.makeText(Game.this, message, Toast.LENGTH_LONG).show();
            }
        });
    }

    @Override
    public void displayTransientMessage(final String message) {
        if (!prefConfig.disableWarnings) {
            runOnUiThread(new Runnable() {
                @Override
                public void run() {
                    Toast.makeText(Game.this, message, Toast.LENGTH_LONG).show();
                }
            });
        }
    }

    @Override
    public void rumble(short controllerNumber, short lowFreqMotor, short highFreqMotor) {
        LimeLog.info(String.format((Locale)null, "Rumble on gamepad %d: %04x %04x", controllerNumber, lowFreqMotor, highFreqMotor));

        controllerHandler.handleRumble(controllerNumber, lowFreqMotor, highFreqMotor);
    }

    @Override
    public void rumbleTriggers(short controllerNumber, short leftTrigger, short rightTrigger) {
        LimeLog.info(String.format((Locale)null, "Rumble on gamepad triggers %d: %04x %04x", controllerNumber, leftTrigger, rightTrigger));

        controllerHandler.handleRumbleTriggers(controllerNumber, leftTrigger, rightTrigger);
    }

    @Override
    public void setHdrMode(boolean enabled, byte[] hdrMetadata) {
        DiagnosticReport.playbackEvent("stream.android.hdr_mode",
                "Display HDR mode: " + (enabled ? "enabled" : "disabled"), enabled ? 1 : 0);
        decoderRenderer.setHdrMode(enabled, hdrMetadata);
    }

    @Override
    public void setMotionEventState(short controllerNumber, byte motionType, short reportRateHz) {
        controllerHandler.handleSetMotionEventState(controllerNumber, motionType, reportRateHz);
    }

    @Override
    public void setControllerLED(short controllerNumber, byte r, byte g, byte b) {
        controllerHandler.handleSetControllerLED(controllerNumber, r, g, b);
    }

    @Override
    public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {
        if (!surfaceCreated) {
            throw new IllegalStateException("Surface changed before creation!");
        }

        if (!attemptedConnection) {
            attemptedConnection = true;

            // Update GameManager state to indicate we're "loading" while connecting
            UiHelper.notifyStreamConnecting(Game.this);

            decoderRenderer.setRenderTarget(holder);
            connecting = true;
            conn.start(new AndroidAudioRenderer(Game.this, prefConfig.enableAudioFx),
                    decoderRenderer, Game.this);
        }
    }

    @Override
    public void surfaceCreated(SurfaceHolder holder) {
        float desiredFrameRate;

        surfaceCreated = true;
        DiagnosticReport.playbackEvent("stream.android.surface_state", "Video surface created", 1);

        // Android will pick the lowest matching refresh rate for a given frame rate value, so we want
        // to report the true FPS value if refresh rate reduction is enabled. We also report the true
        // FPS value if there's no suitable matching refresh rate. In that case, Android could try to
        // select a lower refresh rate that avoids uneven pull-down (ex: 30 Hz for a 60 FPS stream on
        // a display that maxes out at 50 Hz).
        if (mayReduceRefreshRate() || desiredRefreshRate < prefConfig.fps) {
            desiredFrameRate = prefConfig.fps;
        }
        else {
            // Otherwise, we will pretend that our frame rate matches the refresh rate we picked in
            // prepareDisplayForRendering(). This will usually be the highest refresh rate that our
            // frame rate evenly divides into, which ensures the lowest possible display latency.
            desiredFrameRate = desiredRefreshRate;
        }

        // Tell the OS about our frame rate to allow it to adapt the display refresh rate appropriately
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            // We want to change frame rate even if it's not seamless, since prepareDisplayForRendering()
            // will not set the display mode on S+ if it only differs by the refresh rate. It depends
            // on us to trigger the frame rate switch here.
            holder.getSurface().setFrameRate(desiredFrameRate,
                    Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE,
                    Surface.CHANGE_FRAME_RATE_ALWAYS);
        }
        else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            holder.getSurface().setFrameRate(desiredFrameRate,
                    Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE);
        }
    }

    @Override
    public void surfaceDestroyed(SurfaceHolder holder) {
        if (!surfaceCreated) {
            throw new IllegalStateException("Surface destroyed before creation!");
        }
        DiagnosticReport.playbackEvent("stream.android.surface_state", "Video surface destroyed", 0);

        if (attemptedConnection) {
            // Let the decoder know immediately that the surface is gone
            decoderRenderer.prepareForStop();

            if (connecting || connected) {
                stopConnection(null, !television && (isFinishing() || leavingStream || inPictureInPicture()));
            }
        }
    }

    @Override
    public void mouseMove(int deltaX, int deltaY) {
        conn.sendMouseMove((short) deltaX, (short) deltaY);
    }

    @Override
    public void mouseButtonEvent(int buttonId, boolean down) {
        byte buttonIndex;

        switch (buttonId)
        {
        case EvdevListener.BUTTON_LEFT:
            buttonIndex = MouseButtonPacket.BUTTON_LEFT;
            break;
        case EvdevListener.BUTTON_MIDDLE:
            buttonIndex = MouseButtonPacket.BUTTON_MIDDLE;
            break;
        case EvdevListener.BUTTON_RIGHT:
            buttonIndex = MouseButtonPacket.BUTTON_RIGHT;
            break;
        case EvdevListener.BUTTON_X1:
            buttonIndex = MouseButtonPacket.BUTTON_X1;
            break;
        case EvdevListener.BUTTON_X2:
            buttonIndex = MouseButtonPacket.BUTTON_X2;
            break;
        default:
            LimeLog.warning("Unhandled button: "+buttonId);
            return;
        }

        if (down) {
            conn.sendMouseButtonDown(buttonIndex);
        }
        else {
            conn.sendMouseButtonUp(buttonIndex);
        }
    }

    @Override
    public void mouseVScroll(byte amount) {
        conn.sendMouseScroll(amount);
    }

    @Override
    public void mouseHScroll(byte amount) {
        conn.sendMouseHScroll(amount);
    }

    @Override
    public void keyboardEvent(boolean buttonDown, short keyCode) {
        int target = keySettings.target(keyCode);
        short keyMap = keyboardTranslator.translate(target, -1);
        if (keyMap != 0) {
            // handleSpecialKeys() takes the Android keycode
            if (handleSpecialKeys(keyCode, buttonDown)) {
                return;
            }

            sendOwnedKey(-1, keyCode, target, keyMap, buttonDown, (byte)0, null);
        }
    }

    @Override
    public void onSystemUiVisibilityChange(int visibility) {
        // Don't do anything if we're not connected
        if (!connected) {
            return;
        }

        // This flag is set for all devices
        if ((visibility & View.SYSTEM_UI_FLAG_FULLSCREEN) == 0) {
            hideSystemUi(2000);
        }
        else if ((visibility & View.SYSTEM_UI_FLAG_HIDE_NAVIGATION) == 0) {
            hideSystemUi(2000);
        }
    }

    @Override
    public void onPerfUpdate(final String text) {
        runOnUiThread(new Runnable() {
            @Override
            public void run() {
                String mouseStats = mouseInputStats.takeSummary(android.os.SystemClock.uptimeMillis());
                String touchStats = touchInputStats.takeSummary(android.os.SystemClock.uptimeMillis())
                        .replace("Mouse input:", "Touch input:");
                String engineStats = buildEnginePerformanceStatus();
                performanceOverlayView.setText(text + engineStats + inviteRouteStatus +
                        (mouseStats.isEmpty() ? "" : "\n" + mouseStats) +
                        (touchStats.isEmpty() ? "" : "\n" + touchStats));
            }
        });
    }

    @Override
    public void onVideoThroughputSample(int receivedKbps, int lost, int frames, int rttMs, long sampledAtMs) {
        runOnUiThread(() -> {
            if (autoBitrateSession != null && connected && !streamPageStopped) {
                autoBitrateSession.recordThroughputSample(receivedKbps, sampledAtMs);
                applyBitrateFeedback(receivedKbps, lost, frames, rttMs, sampledAtMs);
            }
        });
    }

    private void applyBitrateFeedback(int receivedKbps, int lost, int frames, int rttMs, long sampledAtMs) {
        if (conn == null || !conn.supportsPiuLinkControl() ||
                streamBitrateChangePending || manualStreamBitrateKbps > 0) return;
        int applied = conn.getAppliedLiveBitrate();
        int target = autoBitrateSession.nextEncoderTarget(applied, receivedKbps, lost, frames, rttMs, sampledAtMs);
        if (target > 0 && conn.setLiveBitrate(target)) {
            lastRequestedNetworkBitrate = target;
            LimeLog.info("Adaptive bitrate request " + applied + " -> " + target +
                    " Kbps, lost " + lost + "/" + frames + " frames, RTT " + rttMs + " ms");
        }
    }

    private String buildEnginePerformanceStatus() {
        NvConnection connection = conn;
        int ceilingKbps = autoBitrateSession != null
                ? autoBitrateSession.getSelectedKbps() : prefConfig.bitrate;
        if (connection == null || !connection.supportsPiuLinkControl()) {
            return "\n" + getString(R.string.perf_compact_rate_unsupported,
                    ceilingKbps / 1000f);
        }

        int appliedKbps = connection.getAppliedLiveBitrate();
        String historyMbps = autoBitrateSession != null &&
                autoBitrateSession.hasHistoricalVideoThroughput()
                ? String.format(Locale.US, "%.2f Mbps",
                        autoBitrateSession.getHistoricalVideoKbps() / 1000f)
                : getString(R.string.perf_compact_collecting);
        int adaptiveState = connection.getContentAdaptiveState();
        String adaptive = adaptiveState == 2
                ? getString(R.string.perf_compact_adaptive_on)
                : adaptiveState == 1
                ? getString(R.string.perf_compact_adaptive_off)
                : adaptiveState == 0
                ? getString(R.string.perf_compact_adaptive_rejected)
                : contentAdaptiveControlTimedOut
                ? getString(R.string.perf_compact_adaptive_timeout)
                : getString(R.string.perf_compact_adaptive_pending);
        String hostTarget = appliedKbps > 0
                ? String.format(Locale.US, "%.1f Mbps", appliedKbps / 1000f)
                : getString(R.string.perf_compact_collecting);
        String networkMode = getString(autoBitrateSession == null || manualStreamBitrateKbps > 0 ? R.string.perf_rate_manual :
                appliedKbps > 0 ? R.string.perf_rate_auto : R.string.perf_rate_startup_only);
        return "\n" + getString(R.string.perf_compact_rate,
                historyMbps, ceilingKbps / 1000f, hostTarget) +
                "\n" + getString(R.string.perf_compact_ceiling,
                networkMode, adaptive);
    }

    private String buildNetworkPathStatus() {
        NetworkPathClassifier.Path path = NetworkPathClassifier.classify(
                getIntent().getStringExtra(EXTRA_HOST));
        switch (path) {
            case IPV4_DIRECT:
                return getString(R.string.perf_overlay_network_path_ipv4);
            case IPV6_DIRECT:
                return getString(R.string.perf_overlay_network_path_ipv6);
            case TAILSCALE_MANAGED:
                return getString(R.string.perf_overlay_network_path_tailscale);
            default:
                return getString(R.string.perf_overlay_network_path_unknown);
        }
    }

    private String getActiveVideoCodecDescription() {
        int format = decoderRenderer != null ? decoderRenderer.getActiveVideoFormat() : 0;
        String codec;
        if ((format & MoonBridge.VIDEO_FORMAT_MASK_AV1) != 0) {
            codec = "AV1";
        }
        else if ((format & MoonBridge.VIDEO_FORMAT_MASK_H265) != 0) {
            codec = "HEVC/H.265";
        }
        else if ((format & MoonBridge.VIDEO_FORMAT_MASK_H264) != 0) {
            codec = "H.264/AVC";
        }
        else {
            codec = "Unknown";
        }
        if ((format & MoonBridge.VIDEO_FORMAT_MASK_10BIT) != 0) {
            codec += " 10-bit HDR";
        }
        return codec;
    }

    @Override
    public void onUsbPermissionPromptStarting() {
        // Disable PiP auto-enter while the USB permission prompt is on-screen. This prevents
        // us from entering PiP while the user is interacting with the OS permission dialog.
        suppressPipRefCount++;
        updatePipAutoEnter();
    }

    @Override
    public void onUsbPermissionPromptCompleted() {
        suppressPipRefCount--;
        updatePipAutoEnter();
    }

    @Override
    public boolean onKey(View view, int keyCode, KeyEvent keyEvent) {
        if (view == streamView && handleStreamOverlayNavigation(keyCode, keyEvent)) {
            return true;
        }
        switch (keyEvent.getAction()) {
            case KeyEvent.ACTION_DOWN:
                return handleKeyDown(keyEvent);
            case KeyEvent.ACTION_UP:
                return handleKeyUp(keyEvent);
            case KeyEvent.ACTION_MULTIPLE:
                return handleKeyMultiple(keyEvent);
            default:
                return false;
        }
    }
}
