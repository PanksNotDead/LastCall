package app.lastcall.client;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.content.pm.ServiceInfo;
import android.net.ConnectivityManager;
import android.net.LinkProperties;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.NetworkRequest;
import android.net.VpnService;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.os.ParcelFileDescriptor;
import android.service.quicksettings.TileService;
import app.lastcall.ui.Ui;
import java.util.Set;
import org.json.JSONArray;
import org.json.JSONObject;

/** VPN-служба: держит ядро, создаёт интерфейс и показывает уведомление. */
public final class Tunnel extends VpnService {
    static final int OFF = 0, BUSY = 1, ON = 2, DENIED = 3;
    static final String STOP = "app.lastcall.STOP";

    /** Состояние для экрана; меняется только в главном потоке. */
    static final class State { int phase = OFF; String text = "", mode = "", code = ""; long rx, tx, since; int links, rtt; long dlDone, dlTotal; String dlError = ""; java.io.File dlReady; boolean downloading; }
    static final State state = new State();
    static Runnable listener;

    private final Handler ui = new Handler(Looper.getMainLooper());
    private Thread loop;
    private volatile boolean quit;
    private ConnectivityManager.NetworkCallback watch;
    private Network current;
    private String shown = "", address = "";

    static void start(Context c) { c.startForegroundService(new Intent(c, Tunnel.class)); }
    static void stop(Context c) { if (state.phase != OFF) c.startService(new Intent(c, Tunnel.class).setAction(STOP)); }

    @Override public int onStartCommand(Intent i, int flags, int id) {
        if (i != null && STOP.equals(i.getAction())) { finish(); return START_NOT_STICKY; }
        note("Подключаемся");
        if (loop != null) return START_STICKY;
        Prefs p = new Prefs(this);
        if (p.link().isEmpty() || prepare(this) != null) { finish(); return START_NOT_STICKY; }
        String err;
        try {
            JSONObject c = new JSONObject().put("link", p.link()).put("key", p.key()).put("hw", p.hardware()).put("name", Build.MANUFACTURER + " " + Build.MODEL).put("mode", p.mode()).put("calls", new JSONArray(p.calls()));
            if (!p.vk().isEmpty()) c.put("vk", new JSONObject(p.vk()));
            err = Core.start(c.toString());
        } catch (Exception e) { err = String.valueOf(e.getMessage()); }
        if (err != null) { set(DENIED, err, ""); finish(); return START_NOT_STICKY; }
        set(BUSY, "Подключаемся", "");
        quit = false;
        loop = new Thread(this::pump, "status");
        loop.start();
        network();
        return START_STICKY;
    }

    private void pump() {
        while (!quit) {
            String s = Core.next(30_000);
            if (s == null || quit) continue;
            try { JSONObject j = new JSONObject(s); ui.post(() -> { if (!quit) on(j); }); } catch (Exception ignored) { }
        }
    }

    private void on(JSONObject j) {
        switch (j.optString("t")) {
            case "connecting": set(BUSY, j.optString("step"), ""); break;
            case "waiting": set(BUSY, "Не получилось: " + j.optString("why") + ". Повторим через " + j.optInt("secs") + " с", ""); break;
            case "connected":
                learn(j);
                // Интерфейс пересоздаём, только если сменился адрес: открытые соединения переживают переподключение.
                if (!j.optString("ip").equals(address) && !open(j)) { set(DENIED, "Система не разрешила создать VPN", ""); finish(); return; }
                state.mode = j.optString("mode");
                state.since = android.os.SystemClock.elapsedRealtime();
                set(ON, "Подключено", "");
                break;
            case "update": learn(j); fire(); break;
            case "account": { JSONObject a = j.optJSONObject("vk"); new Prefs(this).vk(a == null ? "" : a.toString()); fire(); break; }
            case "traffic": state.rx = j.optLong("rx"); state.tx = j.optLong("tx"); state.links = j.optInt("links"); state.rtt = j.optInt("rtt"); fire(); break;
            case "download": state.downloading = true; state.dlDone = j.optLong("done"); state.dlTotal = j.optLong("total"); fire(); break;
            case "downloaded": state.downloading = false; state.dlReady = new java.io.File(j.optString("path")); fire(); break;
            case "downloadfailed": state.downloading = false; state.dlError = j.optString("why"); fire(); break;
            case "denied": set(DENIED, reason(j.optString("code")), j.optString("code")); finish(); break;
            default:
        }
    }
    static String reason(String code) {
        switch (code) {
            case "expired": return "Подписка закончилась. Продлите её в боте";
            case "blocked": return "Доступ приостановлен. Напишите в поддержку";
            case "other_phone": return "Эта ссылка уже работает на другом телефоне. Возьмите в боте новую";
            case "limit": return "Подключено больше телефонов, чем оплачено";
            case "trial_used": return "На этом телефоне пробный период уже был. Оформите подписку в боте";
            case "unknown": return "Ссылка больше не действует. Возьмите в боте новую";
            case "need_vk": return "VK не пускает гостей. Войдите в свой аккаунт VK ниже";
            case "vk_auth": return "Вход в VK устарел. Войдите заново ниже";
            default: return "Сервер отказал в подключении";
        }
    }
    private void learn(JSONObject j) {
        Prefs p = new Prefs(this);
        p.until(j.optLong("until"));
        JSONArray c = j.optJSONArray("calls");
        if (c != null && c.length() == 2 && !c.optString(0).isEmpty() && !c.optString(1).isEmpty()) p.calls(c.toString());
        JSONObject a = j.optJSONObject("apps");
        if (a != null) p.serverApps(a.toString());
    }

    private boolean open(JSONObject j) {
        try {
            Builder b = new Builder().setSession("LastCall").setMtu(1320).addAddress(j.getString("ip"), 32).addRoute("0.0.0.0", 0).setConfigureIntent(screen());
            JSONArray dns = j.optJSONArray("dns");
            for (int i = 0; dns != null && i < dns.length(); i++) b.addDnsServer(dns.getString(i));
            Prefs p = new Prefs(this);
            Set<String> apps = p.apps();
            boolean only = p.filter() == 1 && !apps.isEmpty();
            // Звонок с VK должен идти мимо туннеля, поэтому само приложение в него не попадает.
            if (!only) b.addDisallowedApplication(getPackageName());
            if (only || p.filter() == 2) for (String a : apps) {
                if (a.equals(getPackageName())) continue;
                try { if (only) b.addAllowedApplication(a); else b.addDisallowedApplication(a); } catch (PackageManager.NameNotFoundException ignored) { }
            }
            if (Build.VERSION.SDK_INT >= 29) b.setMetered(false);
            ParcelFileDescriptor fd = b.establish();
            if (fd == null) return false;
            address = j.getString("ip");
            Core.setTun(fd.detachFd());
            return true;
        } catch (Exception e) { return false; }
    }

    /** Следит за сменой Wi-Fi и мобильной сети. */
    private void network() {
        ConnectivityManager m = getSystemService(ConnectivityManager.class);
        watch = new ConnectivityManager.NetworkCallback() {
            @Override public void onAvailable(Network n) { ui.post(() -> { boolean changed = current != null && !n.equals(current); current = n; if (Build.VERSION.SDK_INT >= 22) setUnderlyingNetworks(new Network[]{n}); if (changed) Core.networkChanged(); }); }
        };
        NetworkRequest r = new NetworkRequest.Builder().addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET).addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN).build();
        if (Build.VERSION.SDK_INT >= 31) m.registerBestMatchingNetworkCallback(r, watch, ui); else m.requestNetwork(r, watch, ui);
    }

    private void set(int phase, String text, String code) {
        state.phase = phase;
        state.text = text;
        state.code = code;
        if (phase == BUSY || phase == ON) note(phase == ON ? "Подключено" : text);
        fire();
        TileService.requestListeningState(this, new android.content.ComponentName(this, Tile.class));
    }
    private static void fire() { if (listener != null) listener.run(); }

    private PendingIntent screen() { return PendingIntent.getActivity(this, 0, new Intent(this, MainActivity.class), PendingIntent.FLAG_IMMUTABLE); }
    private void note(String text) {
        if (text.equals(shown)) return;
        shown = text;
        NotificationManager m = getSystemService(NotificationManager.class);
        m.createNotificationChannel(new NotificationChannel("vpn", "Состояние подключения", NotificationManager.IMPORTANCE_LOW));
        PendingIntent off = PendingIntent.getService(this, 1, new Intent(this, Tunnel.class).setAction(STOP), PendingIntent.FLAG_IMMUTABLE);
        Notification n = new Notification.Builder(this, "vpn").setSmallIcon(R.drawable.ic_stat).setColor(Ui.DEEP).setContentTitle("LastCall").setContentText(text).setContentIntent(screen()).setOngoing(true).setShowWhen(false)
            .addAction(new Notification.Action.Builder(null, "Отключить", off).build()).build();
        if (Build.VERSION.SDK_INT >= 34) startForeground(1, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_SYSTEM_EXEMPTED); else startForeground(1, n);
    }

    private void finish() {
        quit = true;
        Core.stop();
        if (watch != null) { getSystemService(ConnectivityManager.class).unregisterNetworkCallback(watch); watch = null; }
        loop = null;
        current = null;
        address = shown = "";
        if (state.phase != DENIED) { state.phase = OFF; state.text = ""; }
        state.rx = state.tx = state.links = 0;
        fire();
        TileService.requestListeningState(this, new android.content.ComponentName(this, Tile.class));
        stopForeground(STOP_FOREGROUND_REMOVE);
        stopSelf();
    }
    @Override public void onRevoke() { finish(); }
    @Override public void onDestroy() { if (!quit) finish(); super.onDestroy(); }
}
