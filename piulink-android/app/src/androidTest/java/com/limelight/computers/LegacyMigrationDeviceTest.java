package com.limelight.computers;

import android.content.Context;
import android.content.ContextWrapper;
import android.database.DatabaseErrorHandler;
import android.database.sqlite.SQLiteDatabase;
import androidx.test.platform.app.InstrumentationRegistry;
import org.junit.Test;
import java.io.File;
import java.util.UUID;
import static org.junit.Assert.*;

public class LegacyMigrationDeviceTest {
    @Test public void failedImportKeepsLegacyFileAndRetriesAtomically() {
        Context base = InstrumentationRegistry.getInstrumentation().getTargetContext();
        String prefix = "qa-" + UUID.randomUUID() + "-";
        Context isolated = new ContextWrapper(base) {
            @Override public File getDatabasePath(String name) { return base.getDatabasePath(prefix + name); }
            @Override public SQLiteDatabase openOrCreateDatabase(String name, int mode,
                    SQLiteDatabase.CursorFactory factory, DatabaseErrorHandler handler) {
                return base.openOrCreateDatabase(prefix + name, mode, factory, handler);
            }
            @Override public boolean deleteDatabase(String name) { return base.deleteDatabase(prefix + name); }
        };
        String current = "computers4.db", legacy = "computers2.db";
        try {
            new ComputerDatabaseManager(isolated).close();
            try (SQLiteDatabase db = base.openOrCreateDatabase(prefix + legacy, 0, null)) {
                db.execSQL("CREATE TABLE Computers (uuid TEXT, name TEXT, local TEXT, remote TEXT, manual TEXT, mac TEXT)");
                db.execSQL("INSERT INTO Computers VALUES ('one','first','192.0.2.1',NULL,NULL,NULL),('two','second',NULL,NULL,'192.0.2.2',NULL)");
            }
            try (SQLiteDatabase db = base.openOrCreateDatabase(prefix + current, 0, null)) {
                db.execSQL("CREATE TRIGGER reject_test BEFORE INSERT ON Computers WHEN NEW.UUID='two' BEGIN SELECT RAISE(ABORT,'test'); END");
            }
            ComputerDatabaseManager first = new ComputerDatabaseManager(isolated);
            try {
                assertTrue(isolated.getDatabasePath(legacy).isFile());
                assertTrue(first.getAllComputers().isEmpty());
            } finally { first.close(); }
            try (SQLiteDatabase db = base.openOrCreateDatabase(prefix + current, 0, null)) {
                db.execSQL("DROP TRIGGER reject_test");
            }
            ComputerDatabaseManager retry = new ComputerDatabaseManager(isolated);
            try {
                assertFalse(isolated.getDatabasePath(legacy).exists());
                assertEquals(2, retry.getAllComputers().size());
                assertEquals("192.0.2.2", retry.getComputerByUUID("two").manualAddress.address);
            } finally { retry.close(); }
        } finally {
            isolated.deleteDatabase(legacy);
            isolated.deleteDatabase(current);
        }
    }
}
