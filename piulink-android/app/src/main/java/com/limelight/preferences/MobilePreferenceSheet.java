package com.limelight.preferences;

import android.app.AlertDialog;
import android.content.Context;
import android.view.View;
import android.widget.ListView;
import android.widget.TextView;

import com.limelight.R;
import com.limelight.utils.UiHelper;

final class MobilePreferenceSheet {
    static void show(AlertDialog dialog) {
        if (dialog == null) return;
        Context context = dialog.getContext();
        if (!UiHelper.isTouchscreenClient(context)) {
            com.limelight.utils.FluidMotion.attachDialog(dialog);
            return;
        }
        com.limelight.utils.TouchDialog.fitOnShow(dialog);
        ListView choices = dialog.getListView();
        if (choices != null) {
            int gap = com.limelight.utils.FluidMotion.dp(context, 7f);
            int hPad = com.limelight.utils.FluidMotion.dp(context, 14f);
            choices.setDivider(new android.graphics.drawable.ColorDrawable(android.graphics.Color.TRANSPARENT));
            choices.setDividerHeight(gap);
            choices.setSelector(android.R.color.transparent);
            choices.setPadding(hPad, gap / 2, hPad, hPad);
            choices.setClipToPadding(false);
            com.limelight.utils.FluidMotion.installListRowSprings(choices);
        }
    }

    static void value(View row, CharSequence current) {
        TextView field = row.findViewById(R.id.detailChoiceValue);
        if (field == null) return;
        field.setText(current);
        field.setVisibility(current == null || current.length() == 0 ? View.GONE : View.VISIBLE);
    }

    private MobilePreferenceSheet() { }
}
