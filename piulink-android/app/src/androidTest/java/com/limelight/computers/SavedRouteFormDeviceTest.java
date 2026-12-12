package com.limelight.computers;

import android.widget.EditText;
import android.widget.TextView;
import androidx.test.core.app.ActivityScenario;
import com.limelight.R;
import com.limelight.preferences.AddComputerManually;
import java.lang.reflect.Method;
import java.util.Collections;
import org.junit.Test;
import static org.junit.Assert.assertEquals;

public class SavedRouteFormDeviceTest {
    @Test public void choosingHistoryUpdatesAddressAndClearsPriorCredentials() throws Exception {
        ConnectionHistory.Route route = new ConnectionHistory.Route("127.0.0.1:1", null);
        ConnectionHistory host = new ConnectionHistory("test-id", "Local fixture", Collections.singletonList(route));
        Method choose = AddComputerManually.class.getDeclaredMethod("connectRoute", ConnectionHistory.class,
                ConnectionHistory.Route.class);
        choose.setAccessible(true);
        try (ActivityScenario<AddComputerManually> scenario = ActivityScenario.launch(AddComputerManually.class)) {
            scenario.onActivity(form -> {
                TextView address = form.findViewById(R.id.hostTextView);
                EditText password = form.findViewById(R.id.connectionPassword);
                address.setText("127.0.0.1:2");
                password.setText("old-entry");
                try { choose.invoke(form, host, route); }
                catch (ReflectiveOperationException e) { throw new AssertionError(e); }
                assertEquals(route.value, address.getText().toString());
                assertEquals("", password.getText().toString());
            });
        }
    }
}
