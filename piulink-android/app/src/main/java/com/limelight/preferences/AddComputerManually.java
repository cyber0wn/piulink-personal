package com.limelight.preferences;

import androidx.core.content.ContextCompat;

import java.net.Inet4Address;
import java.net.InetAddress;
import java.net.InterfaceAddress;
import java.net.NetworkInterface;
import java.net.URI;
import java.net.URISyntaxException;
import java.util.Collections;

import com.limelight.utils.NetHelper;
import com.limelight.computers.ComputerManagerService;
import com.limelight.R;
import com.limelight.nvstream.http.ComputerDetails;
import com.limelight.nvstream.http.NvHTTP;
import com.limelight.nvstream.jni.MoonBridge;
import com.limelight.utils.Dialog;
import com.limelight.utils.ServerHelper;
import com.limelight.utils.ReminderNotifications;
import com.limelight.utils.TailscaleLauncher;
import com.limelight.utils.UiHelper;

import com.limelight.utils.ThemedActivity;
import android.app.Service;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.ServiceConnection;
import android.os.Bundle;
import android.os.IBinder;
import android.view.KeyEvent;
import android.view.View;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputMethodManager;
import android.widget.TextView;
import android.widget.Toast;

public class AddComputerManually extends ThemedActivity {
    public static final String EXTRA_EXPECTED_HOST = "labs.atipiu.piulink.EXPECTED_HOST";
    public static final String EXTRA_AUTO_ADD_HOST = "labs.atipiu.piulink.AUTO_ADD_HOST";
    public static final String EXTRA_ROUTE_HOST = "labs.atipiu.piulink.ROUTE_HOST";
    public static final String EXTRA_ROUTE_KEY = "labs.atipiu.piulink.ROUTE_KEY";
    private TextView hostText;
    private TextView addressError;
    private TextView passwordHelp;
    private android.widget.EditText connectionPassword;
    private ComputerManagerService.ComputerManagerBinder managerBinder;
    private Thread addThread;
    private android.os.CancellationSignal accessCancellation;
    private ReminderNotifications.Progress progress;
    private boolean serviceBound;
    private boolean visible;
    private String autoAddHost;
    private URI pendingAddress;
    private String pendingHostId;
    private boolean forcePunch;
    private boolean pendingOwnerApproval;
    private String confirmedPin;
    private View requestOwnerButton;
    private final ServiceConnection serviceConnection = new ServiceConnection() {
        public void onServiceConnected(ComponentName name, IBinder binder) {
            managerBinder = (ComputerManagerService.ComputerManagerBinder) binder;
            startSavedRoute();
            startPendingAdd();
        }

        public void onServiceDisconnected(ComponentName name) {
            managerBinder = null;
            cancelAdd();
            if (visible && !isFinishing()) showAddressError(R.string.error_manager_not_running);
        }
    };

    private boolean isWrongSubnetSiteLocalAddress(String address) {
        try {
            InetAddress targetAddress = InetAddress.getByName(address);
            if (!(targetAddress instanceof Inet4Address) || !targetAddress.isSiteLocalAddress()) {
                return false;
            }

            // We have a site-local address. Look for a matching local interface.
            for (NetworkInterface iface : Collections.list(NetworkInterface.getNetworkInterfaces())) {
                for (InterfaceAddress addr : iface.getInterfaceAddresses()) {
                    if (!(addr.getAddress() instanceof Inet4Address) || !addr.getAddress().isSiteLocalAddress()) {
                        // Skip non-site-local or non-IPv4 addresses
                        continue;
                    }

                    if (matchesPrefix(targetAddress.getAddress(), addr.getAddress().getAddress(),
                            addr.getNetworkPrefixLength())) {
                        return false;
                    }
                }
            }

            // Couldn't find a matching interface
            return true;
        } catch (Exception e) {
            // Catch all exceptions because some broken Android devices
            // will throw an NPE from inside getNetworkInterfaces().
            e.printStackTrace();
            return false;
        }
    }

    static boolean matchesPrefix(byte[] left, byte[] right, int bits) {
        if (left.length != right.length || bits < 0 || bits > left.length * 8) return false;
        for (int i = 0; bits > 0; i++, bits -= 8) {
            int mask = 0xff << (8 - Math.min(8, bits));
            if (((left[i] ^ right[i]) & mask) != 0) return false;
        }
        return true;
    }

    static URI parseRawUserInputToUri(String raw) {
        // Chinese keyboards may insert an ideographic stop or full-width port separator.
        String value = raw.trim().replace('。', '.').replace('．', '.').replace('｡', '.').replace('：', ':');
        if (value.regionMatches(true, 0, "http://", 0, 7)) {
            value = value.substring(7);
            if (value.endsWith("/")) value = value.substring(0, value.length() - 1);
        }
        if (value.isEmpty() || value.contains("/") || value.contains("?") || value.contains("#") || value.contains("@")) return null;
        // A bare IPv6 literal has no port. A custom port requires brackets.
        if (!value.startsWith("[") && value.indexOf(':') != value.lastIndexOf(':')) value = "[" + value + "]";
        if (value.endsWith(":")) return null;
        try {
            URI uri = new URI("moonlight://" + value);
            int port = uri.getPort();
            return uri.getHost() != null && (port == -1 || (port >= 1 && port <= 65535)) ? uri : null;
        } catch (URISyntaxException invalid) {
            return null;
        }
    }

    private void submitAddress(String raw) {
        submitAddress(raw, false);
    }

    private void submitAddress(String raw, boolean punch) {
        submitAddress(raw, punch, null);
    }

    private void submitAddress(String raw, boolean punch, String expectedHostId) {
        submitAddress(raw, punch, expectedHostId, false);
    }

    private void submitAddress(String raw, boolean punch, String expectedHostId, boolean askOwner) {
        if (pendingAddress != null || addThread != null) return;
        // 1. 优先识别 RustDesk 风格的 9 位设备 ID，结合密码框完成鉴权解析
        String normalizedDeviceId = com.limelight.computers.HostInvite.normalizeDeviceId(raw);
        if (normalizedDeviceId != null) {
            String pwd = connectionPassword != null ? connectionPassword.getText().toString().trim() : "";
            if (pwd.isEmpty()) {
                showAddressErrorText("请输入目标电脑的连接密码（固定密码或临时密码）");
                if (connectionPassword != null) connectionPassword.requestFocus();
                return;
            }
            resolveDeviceIdAndConnect(normalizedDeviceId, pwd, punch, expectedHostId, askOwner);
            return;
        }
        URI presentation = com.limelight.computers.HostInvite.parsePresentation(raw.trim());
        if (presentation != null) {
            try {
                Intent browser = new Intent(Intent.ACTION_VIEW, android.net.Uri.parse(presentation.toString()));
                browser.addCategory(Intent.CATEGORY_BROWSABLE);
                startActivity(browser);
                hostText.setText("");
            } catch (android.content.ActivityNotFoundException unavailable) {
                showAddressError(R.string.no_presentation_browser);
            }
            return;
        }
        URI parsed = com.limelight.computers.HostInvite.parseUri(raw.trim());
        if (parsed == null && !punch) parsed = parseRawUserInputToUri(raw);
        if (parsed == null) {
            showAddressError(raw.trim().isEmpty() ? R.string.connect_input_empty : R.string.connect_input_invalid);
            hostText.requestFocus();
            return;
        }
        boolean isInviteUri = com.limelight.computers.HostInvite.isInviteScheme(parsed);
        if (isInviteUri && com.limelight.piulink.InviteVpnChoice.offer(this,
                () -> submitAddress(raw, punch, expectedHostId, askOwner))) return;
        showAddressError(0);
        pendingAddress = parsed;
        pendingOwnerApproval = askOwner;
        pendingHostId = expectedHostId;
        forcePunch = punch;
        progress = ReminderNotifications.progress(this, R.string.title_add_pc, getText(R.string.title_add_pc),
                getText(isInviteUri ? R.string.invite_finding : R.string.msg_add_pc), this::cancelAdd);
        startPendingAdd();
    }

    private void startPendingAdd() {
        if (!visible || managerBinder == null || pendingAddress == null || addThread != null) return;
        URI address = pendingAddress;
        boolean punch = forcePunch;
        String expectedHostId = pendingHostId != null ? pendingHostId : getIntent().getStringExtra(EXTRA_EXPECTED_HOST);
        pendingAddress = null;
        String supplied = connectionPassword.getText().length() == 0 ? null : connectionPassword.getText().toString();
        boolean askOwner = pendingOwnerApproval;
        String pin = confirmedPin;
        ComputerManagerService.ComputerManagerBinder binder = managerBinder;
        var cancellation = new android.os.CancellationSignal();
        accessCancellation = cancellation;
        addThread = new Thread(() -> {
            Thread request = Thread.currentThread();
            java.util.concurrent.atomic.AtomicReference<String> connectedId = new java.util.concurrent.atomic.AtomicReference<>(expectedHostId);
            int result;
            boolean invite = com.limelight.computers.HostInvite.isInviteScheme(address);
            ConnectionAttempt attempt = new ConnectionAttempt(invite ? punch ? "p2p" : "signal" : "host");
            try {
                result = addPc(binder, address, punch, expectedHostId, askOwner ? null : supplied, askOwner, pin, connectedId, cancellation, attempt);
            } catch (com.limelight.piulink.access.DeviceAccessFlow.ConfirmHost first) {
                runOnUiThread(() -> {
                    if (addThread != request || !visible || isFinishing()) return;
                    addThread = null;
                    accessCancellation = null;
                    dismissProgress();
                    new com.limelight.utils.TouchDialog(this).setTitle(R.string.device_host_identity)
                        .setMessage(getString(R.string.device_verify_host, first.fingerprint.substring(0,16)))
                        .setNegativeButton(android.R.string.cancel, null).setPositiveButton(R.string.device_match, (dlg, w) -> {
                            if (!address.equals(parseRawUserInputToUri(hostText.getText().toString()))) return;
                            confirmedPin = first.fingerprint;
                            submitAddress(hostText.getText().toString(), punch, expectedHostId, askOwner);
                        }).show();
                });
                return;
            } catch (InterruptedException cancelled) {
                return;
            } catch (IllegalArgumentException invalid) {
                attempt.reason = "invalid";
                result = R.string.addpc_invalid_address;
            } catch (RuntimeException unavailable) {
                attempt.reason = com.limelight.DiagnosticReport.connectionReason(unavailable);
                result = R.string.addpc_fail;
            }
            if (result != R.string.addpc_success && !showsPasswordPrompt(result) &&
                    !request.isInterrupted() && !cancellation.isCanceled()) {
                com.limelight.DiagnosticReport.connection(this, attempt.stage, attempt.reason, 0);
            }
            final int message = result;
            runOnUiThread(() -> {
                if (addThread != request || !visible || isFinishing()) return;
                addThread = null;
                accessCancellation = null;
                dismissProgress();
                if (message == R.string.addpc_success) {
                    if (connectedId.get() != null) setResult(RESULT_OK, new Intent().putExtra(EXTRA_ROUTE_HOST, connectedId.get()));
                    else {
                        setResult(RESULT_OK);
                        Toast.makeText(this, message, Toast.LENGTH_LONG).show();
                    }
                    finish();
                } else if (showsPasswordPrompt(message)) {
                    requestOwnerButton.setVisibility(View.VISIBLE);
                    connectionPassword.setVisibility(View.VISIBLE);
                    connectionPassword.setText("");
                    showPasswordHelp(message == R.string.device_access_password ? 0 : message);
                    connectionPassword.requestFocus();
                    connectionPassword.post(() -> {
                        if (visible && !isFinishing())
                            getSystemService(InputMethodManager.class).showSoftInput(connectionPassword, InputMethodManager.SHOW_IMPLICIT);
                    });
                } else if (message == R.string.invite_punch_failed_entry_open ||
                        message == R.string.invite_punch_failed_entry_unknown ||
                        message == R.string.invite_tunnel_host_unreachable) {
                    new com.limelight.utils.TouchDialog(this)
                            .setTitle(R.string.conn_error_title)
                            .setMessage(message)
                            .setNeutralButton(R.string.diag_upload, (dialog, which) ->
                                    startActivity(new Intent(this, LogActivity.class)))
                            .setPositiveButton(android.R.string.ok, null)
                            .show();
                } else if (expectedHostId != null && getIntent().hasExtra(EXTRA_ROUTE_HOST)) {
                    Dialog.displayDialog(this, R.string.conn_error_title, getString(message), () -> {
                        if (visible && managerBinder != null && !isFinishing()) {
                            ConnectionRoutePicker.show(this, managerBinder, expectedHostId, this::connectRoute);
                        }
                    });
                } else {
                    Dialog.displayDialog(this, R.string.conn_error_title, getString(message), false);
                }
            });
        }, "PiuLink add computer");
        addThread.start();
    }

    private static final class ConnectionAttempt {
        String stage;
        String reason = "unknown";

        ConnectionAttempt(String stage) { this.stage = stage; }

        void progress(int label) {
            if (label == R.string.connection_lookup_invite || label == R.string.connection_verify_invite_identity ||
                    label == R.string.connection_register_punch) stage = "signal";
            else if (label == R.string.connection_probe_punch || label == R.string.connection_verify_tunnel) stage = "p2p";
            else if (label == R.string.connection_probe_lan || label == R.string.connection_verifying_saved_host) stage = "host";
            else if (label == R.string.invite_authorizing) stage = "auth";
            else if (label == R.string.invite_preparing) stage = "stream";
        }
    }

    private int addPc(ComputerManagerService.ComputerManagerBinder binder, URI address, boolean punch, String expectedHostId, String password, boolean askOwner, String pin, java.util.concurrent.atomic.AtomicReference<String> connectedId, android.os.CancellationSignal cancellation, ConnectionAttempt attempt) throws InterruptedException, com.limelight.piulink.access.DeviceAccessFlow.ConfirmHost {
        if (com.limelight.computers.HostInvite.isInviteScheme(address)) {
            try {
                Thread request = Thread.currentThread();
                if (!binder.addInvite(address.toString(), punch, expectedHostId, password, askOwner,
                        stage -> {
                            attempt.progress(stage);
                            runOnUiThread(() -> {
                                if (addThread == request && visible && !isFinishing() && progress != null)
                                    progress.setMessage(getString(stage));
                            });
                        }, cancellation)) {
                    attempt.reason = "unreachable";
                    return R.string.invite_no_route;
                }
                connectedId.set(com.limelight.computers.HostInvite.deviceId(address.toString()));
                return R.string.addpc_success;
            }
            catch (com.limelight.piulink.access.DeviceAccessFlow.AuthRequired access) {
                attempt.stage = "auth";
                attempt.reason = "rejected";
                return accessMessage(access.status);
            }
            catch (com.limelight.computers.DirectInviteTunnel.PublicDirectDisabled closed) {
                attempt.stage = "p2p";
                attempt.reason = "rejected";
                return R.string.invite_public_entry_closed;
            }
            catch (com.limelight.computers.DirectInviteTunnel.PunchUnsuccessful failure) {
                attempt.stage = "p2p";
                attempt.reason = com.limelight.DiagnosticReport.connectionReason(failure);
                return failure.publicEntryReportedEnabled ? R.string.invite_punch_failed_entry_open : R.string.invite_punch_failed_entry_unknown;
            }
            catch (com.limelight.computers.DirectInviteTunnel.TunnelHostUnreachable failure) {
                attempt.stage = "p2p";
                attempt.reason = "unreachable";
                return R.string.invite_tunnel_host_unreachable;
            }
            catch (java.io.FileNotFoundException offline) {
                attempt.reason = "offline";
                return R.string.invite_offline;
            }
            catch (java.io.IOException unavailable) {
                attempt.reason = com.limelight.DiagnosticReport.connectionReason(unavailable);
                return R.string.invite_unavailable;
            }
        }
        String host = address.getHost();
        if (host.startsWith("[") && host.endsWith("]")) host = host.substring(1, host.length() - 1);
        ComputerDetails details = new ComputerDetails();
        details.manualAddress = new ComputerDetails.AddressTuple(host,
                address.getPort() == -1 ? NvHTTP.getEffectiveDefaultHttpPort(this) : address.getPort());
        try {
            connectedId.set(binder.addDirect(details.manualAddress, expectedHostId, pin, password, askOwner, cancellation));
            if (connectedId.get() != null) return R.string.addpc_success;
        } catch (com.limelight.piulink.access.DeviceAccessFlow.ConfirmHost first) { throw first; }
        catch (com.limelight.piulink.access.DeviceAccessFlow.AuthRequired auth) {
            attempt.stage = "auth";
            attempt.reason = "rejected";
            return accessMessage(auth.status);
        }
        catch (java.io.IOException error) {
            attempt.reason = com.limelight.DiagnosticReport.connectionReason(error);
            return R.string.direct_host_unavailable;
        }
        if (Thread.currentThread().isInterrupted()) throw new InterruptedException();
        boolean vpn = NetHelper.isActiveNetworkVpn(this);
        if (!vpn && isWrongSubnetSiteLocalAddress(host)) return R.string.addpc_wrong_sitelocal;
        if (!vpn && !NetHelper.isPrivateHostAddress(host)) {
            int ports = MoonBridge.testClientConnectivity(ServerHelper.CONNECTION_TEST_SERVER, 443,
                    MoonBridge.ML_PORT_FLAG_TCP_47984 | MoonBridge.ML_PORT_FLAG_TCP_47989);
            if (ports != MoonBridge.ML_TEST_RESULT_INCONCLUSIVE && ports != 0) return R.string.nettest_text_blocked;
        }
        return R.string.addpc_fail;
    }

    private static int accessMessage(String status) {
        int prompt = com.limelight.piulink.access.DeviceAccessFlow.passwordPrompt(status);
        if (prompt != 0) return prompt;
        switch (status) {
            case "InviteRequired": return R.string.device_access_invite_first;
            case "RateLimited": return R.string.device_access_rate_limited;
            case "Declined": return R.string.device_owner_declined;
            case "RouteDisabled": return R.string.invite_public_entry_closed;
            default: return R.string.device_access_unavailable;
        }
    }

    private static boolean showsPasswordPrompt(int message) {
        return message == R.string.device_access_password || message == R.string.device_access_password_wrong ||
                message == R.string.device_approval_timeout || message == R.string.device_approval_no_reply;
    }

    private void dismissProgress() {
        if (progress != null) { progress.dismiss(); progress = null; }
    }

    private void cancelAdd() {
        pendingAddress = null;
        if (addThread != null) {
            addThread.interrupt();
            addThread = null;
        }
        if (accessCancellation != null) {
            accessCancellation.cancel();
            accessCancellation = null;
        }
        dismissProgress();
    }

    @Override
    public void onConfigurationChanged(android.content.res.Configuration config) {
        super.onConfigurationChanged(config);
        boolean wide = config.orientation == android.content.res.Configuration.ORIENTATION_LANDSCAPE
                && config.screenWidthDp >= 840;
        if (wide == (findViewById(R.id.connectionLocalModel) != null)) return;

        // Keep the live controls and listeners when switching layout during authentication.
        View focused = getCurrentFocus();
        android.view.ViewGroup replacement = (android.view.ViewGroup) getLayoutInflater()
                .inflate(R.layout.activity_add_computer_manually, null);
        for (int id : new int[] { R.id.connectionTopBar, R.id.connectionForm, R.id.connectionShortcuts }) {
            View current = findViewById(id);
            View slot = replacement.findViewById(id);
            android.view.ViewGroup parent = (android.view.ViewGroup) slot.getParent();
            int index = parent.indexOfChild(slot);
            android.view.ViewGroup.LayoutParams params = slot.getLayoutParams();
            parent.removeView(slot);
            ((android.view.ViewGroup) current.getParent()).removeView(current);
            parent.addView(current, index, params);
        }
        setContentView(replacement);
        UiHelper.notifyNewRootView(this);
        bindLocalModel();
        if (focused != null && focused.isAttachedToWindow()) focused.requestFocus();
    }

    private void bindLocalModel() {
        TextView localModel = findViewById(R.id.connectionLocalModel);
        if (localModel != null) localModel.setText(android.os.Build.MODEL);
    }

    @Override protected void onStart() {
        super.onStart();
        visible = true;
        startSavedRoute();
        if (serviceBound && autoAddHost != null && !autoAddHost.isEmpty()) {
            String initial = autoAddHost;
            autoAddHost = null;
            submitAddress(initial);
        }
    }

    @Override protected void onStop() {
        visible = false;
        connectionPassword.setTransformationMethod(android.text.method.PasswordTransformationMethod.getInstance());
        ((android.widget.Button) findViewById(R.id.togglePassword)).setText(R.string.access_show);
        cancelAdd();
        Dialog.closeDialogs(this);
        super.onStop();
    }

    @Override protected void onDestroy() {
        if (serviceBound) unbindService(serviceConnection);
        super.onDestroy();
    }

    @Override protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request != 4726 || result != RESULT_OK || data == null) return;
        String value = data.getStringExtra("SCAN_RESULT");
        if (value == null || value.length() > 8192 ||
                (com.limelight.computers.HostInvite.parseUri(value) == null &&
                 com.limelight.computers.HostInvite.parsePresentation(value) == null)) {
            showAddressError(R.string.invalid_invite_qr);
            return;
        }
        hostText.setText(value);
        submitAddress(value);
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);

        UiHelper.setLocale(this);

        setContentView(R.layout.activity_add_computer_manually);

        UiHelper.notifyNewRootView(this);
        bindLocalModel();

        this.hostText = findViewById(R.id.hostTextView);
        addressError = findViewById(R.id.connectionAddressError);
        passwordHelp = findViewById(R.id.connectionPasswordHelp);
        View scan = findViewById(R.id.scanInvite);
        if (scan != null) {
            // 将原扫码按钮改为自建服务器地址配置入口，配合 9 位设备 ID + 密码使用
            scan.setVisibility(View.VISIBLE);
            if (scan instanceof android.widget.Button) {
                ((android.widget.Button) scan).setText("配置自建服务器地址");
            }
            scan.setOnClickListener(v -> showCustomServerDialog());
        }
        requestOwnerButton = findViewById(R.id.requestOwner);
        requestOwnerButton.setOnClickListener(view ->
                submitAddress(hostText.getText().toString(), forcePunch, pendingHostId, true));
        this.connectionPassword = findViewById(R.id.connectionPassword);
        android.widget.Button togglePassword = findViewById(R.id.togglePassword);
        togglePassword.setOnClickListener(view -> {
            boolean masked = connectionPassword.getTransformationMethod() != null;
            connectionPassword.setTransformationMethod(masked ? null : android.text.method.PasswordTransformationMethod.getInstance());
            connectionPassword.setSelection(connectionPassword.length());
            togglePassword.setText(masked ? R.string.access_hide : R.string.access_show);
        });
        this.connectionPassword.setOnEditorActionListener((field, action, event) -> {
            if (action != EditorInfo.IME_ACTION_DONE) return false;
            submitAddress(hostText.getText().toString(), forcePunch, pendingHostId);
            return true;
        });
        autoAddHost = getIntent().getStringExtra(EXTRA_AUTO_ADD_HOST);
        if (autoAddHost != null && !autoAddHost.isEmpty()) {
            hostText.setText(autoAddHost);
        }
        hostText.setImeOptions(EditorInfo.IME_ACTION_DONE | EditorInfo.IME_FLAG_NO_EXTRACT_UI);
        if (hostText instanceof android.widget.EditText) {
            hostText.setHint("输入 9 位设备 ID（如 384 912 605）或局域网 IP");
        }
        hostText.setOnEditorActionListener(new TextView.OnEditorActionListener() {
            @Override
            public boolean onEditorAction(TextView textView, int actionId, KeyEvent keyEvent) {
                if (actionId == EditorInfo.IME_ACTION_DONE ||
                        (keyEvent != null &&
                                keyEvent.getAction() == KeyEvent.ACTION_DOWN &&
                                keyEvent.getKeyCode() == KeyEvent.KEYCODE_ENTER)) {
                    return handleDoneEvent();
                }
                else if (actionId == EditorInfo.IME_ACTION_PREVIOUS) {
                    // This is how the Fire TV dismisses the keyboard
                    InputMethodManager imm = (InputMethodManager)getSystemService(Context.INPUT_METHOD_SERVICE);
                    imm.hideSoftInputFromWindow(hostText.getWindowToken(), 0);
                    return false;
                }

                return false;
            }
        });

        findViewById(R.id.addPcButton).setOnClickListener(new View.OnClickListener() {
            @Override
            public void onClick(View view) {
                handleDoneEvent();
            }
        });
        findViewById(R.id.historyButton).setOnClickListener(view -> showHistory());
        View punch = findViewById(R.id.punchButton);
        punch.setOnClickListener(view -> submitAddress(hostText.getText().toString(), true));
        hostText.addTextChangedListener(new android.text.TextWatcher() {
            public void beforeTextChanged(CharSequence s, int start, int count, int after) {}
            public void afterTextChanged(android.text.Editable s) {}
            public void onTextChanged(CharSequence s, int start, int before, int count) {
                cancelAdd();
                confirmedPin = null;
                pendingHostId = null;
                forcePunch = false;
                connectionPassword.setText("");
                showAddressError(0);
                requestOwnerButton.setVisibility(View.GONE);
                showPasswordHelp(0);
                updateInviteAction(punch);
            }
        });
        updateInviteAction(punch);
        findViewById(R.id.addPcBackButton).setOnClickListener(new View.OnClickListener() {
            @Override
            public void onClick(View view) {
                finish();
            }
        });
        findViewById(R.id.addPcPrivateNetworkButton).setOnClickListener(new View.OnClickListener() {
            @Override
            public void onClick(View view) {
                TailscaleLauncher.openAppOrPlayStore(AddComputerManually.this);
            }
        });

        for (int btnId : new int[]{
                R.id.addPcButton, R.id.requestOwner, R.id.punchButton, R.id.scanInvite,
                R.id.historyButton, R.id.addPcPrivateNetworkButton, R.id.addPcBackButton, R.id.togglePassword
        }) {
            View btn = findViewById(btnId);
            if (btn != null) com.limelight.utils.FluidMotion.installPressSpring(btn);
        }
        View form = findViewById(R.id.connectionForm);
        if (form instanceof android.view.ViewGroup) {
            form.post(() -> com.limelight.utils.FluidMotion.staggerChildren((android.view.ViewGroup) form, 0));
        }

        // Bind to the ComputerManager service
        serviceBound = bindService(new Intent(AddComputerManually.this,
                    ComputerManagerService.class), serviceConnection, Service.BIND_AUTO_CREATE);
    }

    private void updateInviteAction(View punch) {
        boolean invitation = com.limelight.computers.HostInvite.parseUri(hostText.getText().toString().trim()) != null;
        punch.setVisibility(invitation ? View.VISIBLE : View.GONE);
    }

    private void startSavedRoute() {
        String id = getIntent().getStringExtra(EXTRA_ROUTE_HOST);
        String key = getIntent().getStringExtra(EXTRA_ROUTE_KEY);
        if (!visible || managerBinder == null || id == null || key == null) return;
        getIntent().removeExtra(EXTRA_ROUTE_KEY);
        for (com.limelight.computers.ConnectionHistory host : managerBinder.connectionHistory()) {
            if (!id.equalsIgnoreCase(host.uuid)) continue;
            for (com.limelight.computers.ConnectionHistory.Route route : host.routes) {
                if (key.equals(route.key)) { connectRoute(host, route); return; }
            }
        }
        showAddressError(R.string.history_route_gone);
    }

    private void connectRoute(com.limelight.computers.ConnectionHistory host, com.limelight.computers.ConnectionHistory.Route route) {
        hostText.setText(route.value);
        submitAddress(route.value, false, host.uuid);
    }

    private void showHistory() {
        if (managerBinder == null) { showAddressError(R.string.error_manager_not_running); return; }
        ConnectionRoutePicker.show(this, managerBinder, null, this::connectRoute);
    }

    // Returns true if the event should be eaten
    private boolean handleDoneEvent() {
        if (!serviceBound) showAddressError(R.string.error_manager_not_running);
        else submitAddress(hostText.getText().toString(), forcePunch, pendingHostId);
        return true;
    }

    private void showAddressError(int message) {
        if (message != 0) addressError.setText(message);
        addressError.setVisibility(message == 0 ? View.GONE : View.VISIBLE);
    }

    /**
     * 在错误提示栏展示自定义中文错误信息
     * 参数：message - 错误提示文本，为空时隐藏提示栏
     */
    private void showAddressErrorText(String message) {
        if (message != null && !message.isEmpty()) {
            addressError.setText(message);
            addressError.setVisibility(View.VISIBLE);
        } else {
            addressError.setVisibility(View.GONE);
        }
    }

    /**
     * 读取或保存用户配置的自建 Docker 信令服务器地址
     * 返回：当前生效的服务基础 URL
     */
    private String getConfiguredServiceBase() {
        android.content.SharedPreferences prefs = getSharedPreferences("piulink_device_id", MODE_PRIVATE);
        String saved = prefs.getString("service_base", "");
        return com.limelight.computers.HostInvite.normalizeServiceBase(saved);
    }

    /**
     * 弹出简洁对话框供用户配置自建 Docker 信令/中继服务器地址
     */
    private void showCustomServerDialog() {
        android.widget.EditText input = new android.widget.EditText(this);
        input.setSingleLine(true);
        input.setHint("例如 http://1.2.3.4:5086/piulink/ 或 1.2.3.4:5086");
        input.setText(getConfiguredServiceBase());
        new com.limelight.utils.TouchDialog(this)
                .setTitle("配置自建服务器地址")
                .setView(input)
                .setNegativeButton(android.R.string.cancel, null)
                .setPositiveButton(android.R.string.ok, (dlg, which) -> {
                    String normalized = com.limelight.computers.HostInvite.normalizeServiceBase(input.getText().toString());
                    getSharedPreferences("piulink_device_id", MODE_PRIVATE)
                            .edit()
                            .putString("service_base", normalized)
                            .apply();
                    Toast.makeText(this, "已保存服务器：" + normalized, Toast.LENGTH_SHORT).show();
                })
                .show();
    }

    /**
     * 在后台线程通过 9 位设备 ID 与密码向自建服务器解析目标主机，成功后自动发起直连/打洞/中继连接
     * 参数：deviceId - 9 位设备 ID；password - 固定或临时密码；punch - 是否强制打洞；expectedHostId - 预期主机 ID；askOwner - 是否询问机主
     */
    private void resolveDeviceIdAndConnect(String deviceId, String password, boolean punch, String expectedHostId, boolean askOwner) {
        showAddressError(0);
        progress = ReminderNotifications.progress(this, R.string.title_add_pc, getText(R.string.title_add_pc),
                "正在通过 9 位设备 ID 验证密码并查找主机…", this::cancelAdd);
        String serviceBase = getConfiguredServiceBase();
        Thread resolveThread = new Thread(() -> {
            try {
                // 1. 向自建服务端提交 9 位设备 ID 与密码摘要，换取标准连接 URI
                URI resolved = com.limelight.computers.HostInvite.resolveByDeviceId(serviceBase, deviceId, password);
                runOnUiThread(() -> {
                    addThread = null;
                    dismissProgress();
                    if (!visible || isFinishing()) return;
                    // 2. 复用现有局域网直连 -> P2P 打洞 -> 云端令牌中继连接链路
                    submitAddress(resolved.toString(), punch, expectedHostId, askOwner);
                });
            } catch (Exception ex) {
                String reason = ex.getMessage() != null ? ex.getMessage() : "设备 ID 解析失败，请检查网络或服务器地址";
                runOnUiThread(() -> {
                    addThread = null;
                    dismissProgress();
                    if (!visible || isFinishing()) return;
                    showAddressErrorText(reason);
                });
            }
        }, "piulink-device-resolve");
        addThread = resolveThread;
        resolveThread.start();
    }

    private void showPasswordHelp(int message) {
        passwordHelp.setText(message == 0 ? R.string.access_password_hint : message);
        passwordHelp.setTextColor(ContextCompat.getColor(AddComputerManually.this, message == 0 ? R.color.piulink_text_secondary : R.color.piulink_danger));
    }
}
