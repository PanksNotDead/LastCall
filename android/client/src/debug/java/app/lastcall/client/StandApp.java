package app.lastcall.client;

import android.app.Application;
import android.system.Os;
import java.io.File;
import java.nio.file.Files;

/** Только для проверочной сборки: направляет приложение на стенд вместо VK. В обычный APK не входит. */
public final class StandApp extends Application {
    @Override public void onCreate() {
        super.onCreate();
        File f = new File(getFilesDir(), "stand");
        if (f.exists()) try { String u = new String(Files.readAllBytes(f.toPath())).trim(); Os.setenv("LASTCALL_RAPI", u, true); Os.setenv("LASTCALL_FB", u, true); } catch (Exception e) { throw new IllegalStateException(e); }
    }
}
