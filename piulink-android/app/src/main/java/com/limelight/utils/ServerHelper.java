package com.limelight.utils;

import android.app.Activity;
import android.content.Intent;
import android.widget.Toast;

import com.limelight.AppView;
import com.limelight.Game;
import com.limelight.R;
import com.limelight.ShortcutTrampoline;
import com.limelight.binding.PlatformBinding;
import com.limelight.computers.ComputerManagerService;
import com.limelight.nvstream.http.ComputerDetails;
import com.limelight.nvstream.http.HostHttpResponseException;
import com.limelight.nvstream.http.NvApp;
import com.limelight.nvstream.http.NvHTTP;
import com.limelight.nvstream.jni.MoonBridge;

import org.xmlpull.v1.XmlPullParserException;

import java.io.FileNotFoundException;
import java.io.IOException;
import java.net.UnknownHostException;
import java.security.cert.CertificateEncodingException;

public class ServerHelper {
    public static final String CONNECTION_TEST_SERVER = "android.conntest.moonlight-stream.org";

    public static ComputerDetails.AddressTuple getCurrentAddressFromComputer(ComputerDetails computer) throws IOException {
        if (computer.activeAddress == null) {
            throw new IOException("No active address for "+computer.name);
        }
        return computer.activeAddress;
    }

    public static Intent createPcShortcutIntent(Activity parent, ComputerDetails computer) {
        Intent i = new Intent(parent, ShortcutTrampoline.class);
        i.putExtra(AppView.NAME_EXTRA, computer.name);
        i.putExtra(AppView.UUID_EXTRA, computer.uuid);
        i.setAction(Intent.ACTION_DEFAULT);
        return i;
    }

    public static Intent createAppShortcutIntent(Activity parent, ComputerDetails computer, NvApp app) {
        Intent i = new Intent(parent, ShortcutTrampoline.class);
        i.putExtra(AppView.NAME_EXTRA, computer.name);
        i.putExtra(AppView.UUID_EXTRA, computer.uuid);
        i.putExtra(Game.EXTRA_APP_NAME, app.getAppName());
        i.putExtra(Game.EXTRA_APP_ID, ""+app.getAppId());
        i.putExtra(Game.EXTRA_APP_HDR, app.isHdrSupported());
        i.setAction(Intent.ACTION_DEFAULT);
        return i;
    }

    private static Intent createStartIntent(Activity parent, NvApp app, ComputerDetails computer,
                                            ComputerManagerService.ComputerManagerBinder managerBinder,
                                            int width, int height) {
        Intent intent = new Intent(parent, Game.class);
        intent.putExtra(Game.EXTRA_HOST, computer.activeAddress.address);
        intent.putExtra(Game.EXTRA_PORT, computer.activeAddress.port);
        intent.putExtra(Game.EXTRA_HTTPS_PORT, computer.httpsPort);
        intent.putExtra(Game.EXTRA_APP_NAME, app.getAppName());
        intent.putExtra(Game.EXTRA_APP_ID, app.getAppId());
        intent.putExtra(Game.EXTRA_APP_HDR, app.isHdrSupported());
        intent.putExtra(Game.EXTRA_UNIQUEID, managerBinder.getUniqueId());
        intent.putExtra(Game.EXTRA_PC_UUID, computer.uuid);
        intent.putExtra(Game.EXTRA_PC_NAME, computer.name);
        if (width > 0 && height > 0) {
            intent.putExtra(Game.EXTRA_STREAM_WIDTH, width);
            intent.putExtra(Game.EXTRA_STREAM_HEIGHT, height);
        }
        try {
            if (computer.serverCert != null) {
                intent.putExtra(Game.EXTRA_SERVER_CERT, computer.serverCert.getEncoded());
            }
        } catch (CertificateEncodingException e) {
            e.printStackTrace();
        }
        return intent;
    }

    public static void doStart(Activity parent, NvApp app, ComputerDetails computer,
                               ComputerManagerService.ComputerManagerBinder managerBinder) {
        boolean superScreen = app != null && app.hasDesktopName()
                && com.limelight.piulink.MonitorSelection.isSuperScreenPreferred(parent, computer.uuid);
        doStart(parent, app, computer, managerBinder, superScreen, parent::startActivity);
    }

    public static void doStart(Activity parent, NvApp app, ComputerDetails computer,
                               ComputerManagerService.ComputerManagerBinder managerBinder,
                               boolean superScreen, java.util.function.Consumer<Intent> launch) {
        doStart(parent, app, computer, managerBinder, superScreen, 0, launch);
    }

    public static void doStart(Activity parent, NvApp app, ComputerDetails computer,
                               ComputerManagerService.ComputerManagerBinder managerBinder,
                               boolean superScreen, int confirmedRunningAppId, java.util.function.Consumer<Intent> launch) {
        if (Game.resumeActiveStream(parent, computer.uuid, app.getAppId(), superScreen)) {
            return;
        }
        if (managerBinder == null) {
            Toast.makeText(parent, R.string.error_manager_not_running, Toast.LENGTH_SHORT).show();
            return;
        }
        if (computer.state == ComputerDetails.State.OFFLINE || computer.activeAddress == null) {
            Toast.makeText(parent, parent.getResources().getString(R.string.pair_pc_offline), Toast.LENGTH_SHORT).show();
            return;
        }
        final String preparedAddress = computer.activeAddress.address;
        ComputerDetails paired = new ComputerDetails(computer);
        com.limelight.piulink.MonitorSelection.connectDefault(parent, computer.uuid,
                preparedAddress, superScreen, () -> {
                    if (paired.serverCert == null) throw new IOException("Host is not paired");
                    NvHTTP http = new NvHTTP(paired.activeAddress, paired.httpsPort, managerBinder.getUniqueId(),
                            paired.serverCert, PlatformBinding.getCryptoProvider(parent));
                    NetHelper.bindToDirectLocalNetwork(parent, http, preparedAddress);
                    return http;
                }, confirmedRunningAppId, (index, width, height, fps, requestId) -> {
            if (computer.state == ComputerDetails.State.OFFLINE || computer.activeAddress == null ||
                    !preparedAddress.equals(computer.activeAddress.address)) {
                com.limelight.piulink.MonitorSelection.release(parent, paired.uuid, preparedAddress, requestId);
                Toast.makeText(parent, R.string.pair_pc_offline, Toast.LENGTH_SHORT).show();
                return;
            }
            Intent intent = createStartIntent(parent, app, computer, managerBinder, width, height);
            intent.putExtra(Game.EXTRA_SUPER_SCREEN, superScreen);
            if (fps > 0) intent.putExtra(Game.EXTRA_STREAM_FPS, fps);
            intent.putExtra(Game.EXTRA_DISPLAY_PREPARATION, requestId);
            try { launch.accept(intent); }
            catch (RuntimeException error) {
                com.limelight.piulink.MonitorSelection.release(parent, paired.uuid, preparedAddress, requestId);
                Toast.makeText(parent, error.getLocalizedMessage(), Toast.LENGTH_LONG).show();
            }
        });
    }

    public static void doNetworkTest(final Activity parent) {
        new Thread(new Runnable() {
            @Override
            public void run() {
                SpinnerDialog spinnerDialog = SpinnerDialog.displayDialog(parent,
                        R.string.nettest_title_waiting,
                        parent.getResources().getString(R.string.nettest_text_waiting),
                        false);

                int ret = MoonBridge.testClientConnectivity(CONNECTION_TEST_SERVER, 443, MoonBridge.ML_PORT_FLAG_ALL);
                spinnerDialog.dismiss();

                String dialogSummary;
                if (ret == MoonBridge.ML_TEST_RESULT_INCONCLUSIVE) {
                    dialogSummary = parent.getResources().getString(R.string.nettest_text_inconclusive);
                }
                else if (ret == 0) {
                    dialogSummary = parent.getResources().getString(R.string.nettest_text_success);
                }
                else {
                    dialogSummary = parent.getResources().getString(R.string.nettest_text_failure);
                    dialogSummary += MoonBridge.stringifyPortFlags(ret, "\n");
                }

                Dialog.displayTip(parent, R.string.nettest_title_done, dialogSummary);
            }
        }).start();
    }

    public static void doQuit(final Activity parent,
                              final ComputerDetails computer,
                              final NvApp app,
                              final ComputerManagerService.ComputerManagerBinder managerBinder,
                              final Runnable onComplete) {
        if (managerBinder == null) {
            Toast.makeText(parent, R.string.error_manager_not_running, Toast.LENGTH_SHORT).show();
            if (onComplete != null) onComplete.run();
            return;
        }
        Toast.makeText(parent, parent.getResources().getString(R.string.applist_quit_app) + " " + app.getAppName() + "...", Toast.LENGTH_SHORT).show();
        new Thread(new Runnable() {
            @Override
            public void run() {
                NvHTTP httpConn;
                String message;
                try {
                    httpConn = new NvHTTP(ServerHelper.getCurrentAddressFromComputer(computer), computer.httpsPort,
                            managerBinder.getUniqueId(), computer.serverCert, PlatformBinding.getCryptoProvider(parent));
                    if (httpConn.quitAppIfCurrent(app.getAppId())) {
                        message = parent.getResources().getString(R.string.applist_quit_success) + " " + app.getAppName();
                    } else {
                        message = parent.getResources().getString(R.string.applist_quit_fail) + " " + app.getAppName();
                    }
                } catch (HostHttpResponseException e) {
                    if (e.getErrorCode() == 599) {
                        message = "This session belongs to another client identity. " +
                                "Open PiuLink Host on the PC and choose End previous session. " +
                                "(Error code: "+e.getErrorCode()+")";
                    }
                    else {
                        message = e.getMessage();
                    }
                } catch (UnknownHostException e) {
                    message = parent.getResources().getString(R.string.error_unknown_host);
                } catch (FileNotFoundException e) {
                    message = parent.getResources().getString(R.string.error_404);
                } catch (IOException | XmlPullParserException e) {
                    message = e.getMessage();
                    e.printStackTrace();
                } finally {
                    if (onComplete != null) {
                        onComplete.run();
                    }
                }

                final String toastMessage = message;
                parent.runOnUiThread(new Runnable() {
                    @Override
                    public void run() {
                        Toast.makeText(parent, toastMessage, Toast.LENGTH_LONG).show();
                    }
                });
            }
        }).start();
    }
}
