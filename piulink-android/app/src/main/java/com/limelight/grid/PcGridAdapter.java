package com.limelight.grid;

import android.content.Context;
import android.view.View;
import android.widget.ImageView;
import android.widget.ProgressBar;
import android.widget.TextView;

import com.limelight.PcView;
import com.limelight.R;
import com.limelight.computers.ConnectionHistory;
import com.limelight.nvstream.http.ComputerDetails;
import com.limelight.nvstream.http.PairingManager;
import com.limelight.preferences.PreferenceConfiguration;

import java.util.Collections;
import java.util.Comparator;

public class PcGridAdapter extends GenericGridAdapter<PcView.ComputerObject> {

    private java.util.function.BiConsumer<View, PcView.ComputerObject> deviceActions;
    public void setDeviceActions(java.util.function.BiConsumer<View, PcView.ComputerObject> actions) { deviceActions = actions; }

    private final java.util.function.Consumer<ComputerDetails> openDesktop;
    private final java.util.function.Consumer<ComputerDetails> openLibrary;

    private final java.util.function.Consumer<ComputerDetails> openSuperScreen;
    private final java.util.function.Consumer<ComputerDetails> openInvite;

    public PcGridAdapter(Context context, PreferenceConfiguration prefs, java.util.function.Consumer<ComputerDetails> openDesktop) {
        this(context, prefs, openDesktop, null);
    }

    public PcGridAdapter(Context context, PreferenceConfiguration prefs,
                         java.util.function.Consumer<ComputerDetails> openDesktop,
                         java.util.function.Consumer<ComputerDetails> openLibrary) {
        this(context, prefs, openDesktop, openLibrary, null);
    }

    public PcGridAdapter(Context context, PreferenceConfiguration prefs,
                         java.util.function.Consumer<ComputerDetails> openDesktop,
                         java.util.function.Consumer<ComputerDetails> openLibrary,
                         java.util.function.Consumer<ComputerDetails> openSuperScreen) {
        this(context, prefs, openDesktop, openLibrary, openSuperScreen, null);
    }

    public PcGridAdapter(Context context, PreferenceConfiguration prefs,
                         java.util.function.Consumer<ComputerDetails> openDesktop,
                         java.util.function.Consumer<ComputerDetails> openLibrary,
                         java.util.function.Consumer<ComputerDetails> openSuperScreen,
                         java.util.function.Consumer<ComputerDetails> openInvite) {
        super(context, openDesktop != null ? R.layout.pc_touch_item : R.layout.pc_grid_item);
        this.openDesktop = openDesktop;
        this.openLibrary = openLibrary;
        this.openSuperScreen = openSuperScreen;
        this.openInvite = openInvite;
    }

    private int getColorCompat(int resource) {
        return android.os.Build.VERSION.SDK_INT >= 23
                ? context.getResources().getColor(resource, context.getTheme())
                : context.getResources().getColor(resource);
    }

    public void updateLayoutWithPreferences(Context context, PreferenceConfiguration prefs) {
        // This will trigger the view to reload with the new layout
        setLayoutId(openDesktop != null ? R.layout.pc_touch_item : R.layout.pc_grid_item);
    }

    public void addComputer(PcView.ComputerObject computer) {
        itemList.add(computer);
        sortList();
    }

    public void sortList() {
        Collections.sort(itemList, new Comparator<PcView.ComputerObject>() {
            @Override
            public int compare(PcView.ComputerObject lhs, PcView.ComputerObject rhs) {
                boolean pairedLeft = lhs.details.pairState == PairingManager.PairState.PAIRED
                        || lhs.details.serverCert != null;
                boolean pairedRight = rhs.details.pairState == PairingManager.PairState.PAIRED
                        || rhs.details.serverCert != null;
                if (pairedLeft != pairedRight) return pairedLeft ? -1 : 1;

                boolean onlineLeft = lhs.details.state == ComputerDetails.State.ONLINE;
                boolean onlineRight = rhs.details.state == ComputerDetails.State.ONLINE;
                if (onlineLeft != onlineRight) return onlineLeft ? -1 : 1;

                long lastUsedLeft = ConnectionHistory.latestUsedMs(context, lhs.details.uuid);
                long lastUsedRight = ConnectionHistory.latestUsedMs(context, rhs.details.uuid);
                if (lastUsedLeft != lastUsedRight) return Long.compare(lastUsedRight, lastUsedLeft);

                int portLeft = lhs.details.activeAddress != null
                        ? lhs.details.activeAddress.port : lhs.details.httpsPort;
                int portRight = rhs.details.activeAddress != null
                        ? rhs.details.activeAddress.port : rhs.details.httpsPort;
                boolean piulinkPortLeft = portLeft == 48989 || portLeft == 48984;
                boolean piulinkPortRight = portRight == 48989 || portRight == 48984;
                if (piulinkPortLeft != piulinkPortRight) return piulinkPortLeft ? -1 : 1;

                return lhs.details.name.compareToIgnoreCase(rhs.details.name);
            }
        });
    }

    public boolean removeComputer(PcView.ComputerObject computer) {
        return itemList.remove(computer);
    }

    @Override
    public void populateView(View parentView, ImageView imgView, ProgressBar prgView, TextView txtView, ImageView overlayView, PcView.ComputerObject obj) {
        TextView statusView = parentView.findViewById(R.id.grid_status);
        imgView.setImageResource(R.drawable.ic_computer);
        if (obj.details.state == ComputerDetails.State.ONLINE) {
            imgView.setAlpha(1.0f);
        }
        else {
            imgView.setAlpha(0.4f);
        }

        if (obj.details.state == ComputerDetails.State.UNKNOWN) {
            prgView.setVisibility(View.VISIBLE);
        }
        else {
            prgView.setVisibility(View.INVISIBLE);
        }

        String displayName = com.limelight.piulink.DeviceRemarks.displayName(context, obj.details);
        txtView.setText(displayName);
        txtView.setAlpha(1.0f);

        String statusText;
        int statusColor;
        switch (obj.details.state) {
            case ONLINE:
                if (obj.details.activeAddress != null && com.limelight.computers.DirectInviteTunnel.isEndpoint(obj.details.activeAddress.address)) {
                    statusText = context.getString(R.string.pcview_status_online_p2p);
                } else if (obj.details.activeAddress != null &&
                        obj.details.activeAddress.equals(obj.details.localAddress)) {
                    statusText = context.getString(R.string.pcview_status_online_lan);
                } else if (obj.details.activeAddress != null &&
                        obj.details.activeAddress.equals(obj.details.manualAddress) &&
                        com.limelight.utils.NetHelper.isPrivateHostAddress(obj.details.activeAddress.address)) {
                    statusText = context.getString(R.string.pcview_status_online_private);
                } else {
                    statusText = context.getString(R.string.pcview_menu_header_online);
                }
                statusColor = R.color.piulink_success;
                break;
            case OFFLINE:
                statusText = context.getString(R.string.pcview_menu_header_offline);
                statusColor = R.color.piulink_danger;
                break;
            default:
                statusText = context.getString(R.string.pcview_menu_header_unknown);
                statusColor = R.color.piulink_warning;
                break;
        }
        boolean unpairedOnline = openDesktop != null && obj.details.state == ComputerDetails.State.ONLINE &&
                obj.details.pairState == PairingManager.PairState.NOT_PAIRED;
        if (unpairedOnline) {
            statusText = context.getString(R.string.home_tap_to_pair, statusText);
            statusColor = R.color.piulink_warning;
        }
        statusView.setText(statusText);
        parentView.setContentDescription(obj.details.name + ", " + statusText);
        View desktop = parentView.findViewById(R.id.pcOpenDesktop);
        boolean available = openDesktop != null && obj.details.state == ComputerDetails.State.ONLINE &&
                obj.details.pairState == PairingManager.PairState.PAIRED && obj.details.serverCert != null;
        boolean canTryDesktop = available || (openDesktop != null && obj.details.serverCert != null &&
                obj.details.state != ComputerDetails.State.ONLINE);
        statusView.setTextColor(getColorCompat(available ? R.color.home_device_online : statusColor));
        if (openDesktop != null) {
            View invite = parentView.findViewById(R.id.pcSavedInvite);
            boolean hasInvite = openInvite != null && obj.details.serverCert != null &&
                    com.limelight.computers.ConnectionHistory.hasAcceptedInvite(context, obj.details.uuid);
            invite.setVisibility(hasInvite ? View.VISIBLE : View.GONE);
            invite.setContentDescription(hasInvite ? context.getString(R.string.open_invite_named, obj.details.name) : null);
            invite.setOnClickListener(hasInvite ? v -> openInvite.accept(obj.details) : null);
            com.limelight.utils.FluidMotion.installPressSpring(invite);

            View pairButton = parentView.findViewById(R.id.pcPairAction);
            if (pairButton != null) {
                boolean canPair = unpairedOnline && openLibrary != null;
                pairButton.setVisibility(canPair ? View.VISIBLE : View.GONE);
                pairButton.setOnClickListener(canPair ? v -> openLibrary.accept(obj.details) : null);
                com.limelight.utils.FluidMotion.installPressSpring(pairButton);
            }

            // A single local illustration keeps additional computers in a compact spatial list.
            ImageView cover = parentView.findViewById(R.id.pcLunarCover);
            boolean first = !itemList.isEmpty() && itemList.get(0) == obj;
            cover.setVisibility(first ? View.VISIBLE : View.GONE);
            if (first) com.limelight.piulink.DesktopCover.bind(context, obj.details.uuid, cover);
            cover.setOnClickListener(canTryDesktop ? v -> openDesktop.accept(obj.details) :
                    obj.details.state == ComputerDetails.State.ONLINE ? v -> openDesktop.accept(obj.details) : null);
            cover.setClickable(canTryDesktop || obj.details.state == ComputerDetails.State.ONLINE);
            cover.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_YES);
            cover.setContentDescription(context.getString(R.string.pc_open_desktop_named, obj.details.name));
            com.limelight.utils.FluidMotion.installPressSpring(cover, 0.985f);

            View more = parentView.findViewById(R.id.pcDeviceActions);
            if (more != null) {
                more.setOnClickListener(v -> { if (deviceActions != null) deviceActions.accept(v, obj); });
                com.limelight.utils.FluidMotion.installPressSpring(more);
            }
            parentView.findViewById(R.id.grid_image_layout).setVisibility(available && first ? View.GONE : View.VISIBLE);
            parentView.setActivated(available);
            View cardSurface = parentView.findViewById(R.id.pcCardSurface);
            if (cardSurface != null) {
                cardSurface.setActivated(available);
                com.limelight.utils.FluidMotion.installPressSpring(cardSurface, 0.98f);
            }
            statusView.setActivated(available);
            statusView.setSelected(unpairedOnline);
            txtView.setTextColor(getColorCompat(R.color.home_ink));
            imgView.setAlpha(obj.details.state == ComputerDetails.State.ONLINE ? 0.96f : 0.45f);
            imgView.setColorFilter(getColorCompat(obj.details.state == ComputerDetails.State.ONLINE
                    ? R.color.home_ink : R.color.home_muted));
            statusView.setCompoundDrawablesRelativeWithIntrinsicBounds(
                    available ? R.drawable.pc_online_dot : (unpairedOnline ? R.drawable.pc_pair_dot : 0),
                    0, 0, 0);
            parentView.findViewById(R.id.pcActions).setVisibility(canTryDesktop ? View.VISIBLE : View.GONE);
            View superScreen = parentView.findViewById(R.id.pcSuperScreen);
            boolean superAvailable = available && openSuperScreen != null;
            superScreen.setVisibility(superAvailable ? View.VISIBLE : View.GONE);
            superScreen.setContentDescription(superAvailable ? context.getString(R.string.pc_super_screen_named, obj.details.name) : null);
            superScreen.setOnClickListener(superAvailable ? v -> openSuperScreen.accept(obj.details) : null);
            com.limelight.utils.FluidMotion.installPressSpring(superScreen);
            View library = parentView.findViewById(R.id.pcOpenLibrary);
            boolean libraryAvailable = available && openLibrary != null;
            library.setVisibility(libraryAvailable ? View.VISIBLE : View.GONE);
            library.setContentDescription(libraryAvailable ? context.getString(R.string.home_apps_named, obj.details.name) : null);
            library.setOnClickListener(libraryAvailable ? v -> openLibrary.accept(obj.details) : null);
            com.limelight.utils.FluidMotion.installPressSpring(library);
        }
        desktop.setVisibility(canTryDesktop ? View.VISIBLE : View.GONE);
        desktop.setContentDescription(canTryDesktop ? context.getString(R.string.pc_open_desktop_named, obj.details.name) : null);
        desktop.setOnClickListener(canTryDesktop ? v -> openDesktop.accept(obj.details) : null);
        com.limelight.utils.FluidMotion.installPressSpring(desktop);

        if (openDesktop != null) {
            // Touch cards use clean 48dp frosted squircle avatars + refined status pills instead of crude overlapping padlocks.
            overlayView.setVisibility(View.GONE);
        }
        else if (obj.details.state == ComputerDetails.State.OFFLINE) {
            overlayView.setImageResource(R.drawable.ic_pc_offline);
            overlayView.setColorFilter(getColorCompat(R.color.piulink_danger));
            overlayView.setAlpha(1.0f);
            overlayView.setVisibility(View.VISIBLE);
        }
        // We must check if the status is exactly online and unpaired
        // to avoid colliding with the loading spinner when status is unknown
        else if (obj.details.state == ComputerDetails.State.ONLINE &&
                obj.details.pairState == PairingManager.PairState.NOT_PAIRED) {
            overlayView.setImageResource(R.drawable.ic_lock);
            overlayView.setColorFilter(getColorCompat(R.color.piulink_blue));
            overlayView.setAlpha(1.0f);
            overlayView.setVisibility(View.VISIBLE);
        }
        else {
            overlayView.setVisibility(View.GONE);
        }
    }
}
