package app.lastcall.client;

import android.Manifest;
import android.app.Activity;
import android.content.Intent;
import android.net.VpnService;
import android.os.Build;
import android.os.Bundle;
import android.view.Gravity;
import android.view.View;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.TextView;
import app.lastcall.ui.Ui;

/** Главный экран. */
public final class MainActivity extends Activity {
    private Prefs prefs;
    private LinearLayout box, upd;
    private boolean shownInstall;
    private Dial dial;
    private TextView status, detail, until;

    @Override protected void onCreate(Bundle b) {
        super.onCreate(b);
        prefs = new Prefs(this);
        if (b == null) incoming(getIntent());
        build();
    }
    @Override protected void onNewIntent(Intent i) { super.onNewIntent(i); incoming(i); }
    @Override protected void onStart() { super.onStart(); Tunnel.listener = this::refresh; build(); }
    @Override protected void onStop() { Tunnel.listener = null; super.onStop(); }

    private void incoming(Intent i) {
        if (i == null || i.getData() == null) return;
        String link = i.getData().toString();
        i.setData(null);
        // Ссылку могла открыть любая страница, поэтому замену подтверждает человек.
        if (prefs.link().isEmpty() || prefs.link().equals(link)) save(link); else Ui.confirm(this, "Заменить подключение?", "Сейчас сохранена другая ссылка. Она будет заменена новой.", "Заменить", () -> save(link));
    }
    private boolean save(String link) {
        String err = Core.checkLink(link);
        if (err != null) { Ui.toast(this, err); return false; }
        Tunnel.stop(this);
        prefs.link(link.trim());
        Tunnel.state.phase = Tunnel.OFF;
        Tunnel.state.text = "";
        build();
        return true;
    }

    private void build() {
        box = Ui.screen(this);
        if (prefs.link().isEmpty()) { welcome(); return; }
        box.addView(Ui.title(this, "LastCall"));
        dial = new Dial(this);
        dial.setOnClickListener(v -> toggle());
        Ui.add(box, dial, 28);
        status = Ui.head(this, "");
        status.setGravity(Gravity.CENTER);
        status.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        Ui.add(box, status, 22);
        detail = Ui.text(this, "", 14, Ui.SOFT);
        detail.setGravity(Gravity.CENTER);
        Ui.add(box, detail, 6);
        LinearLayout c = Ui.card(box);
        until = Ui.text(this, "", 16, Ui.TEXT);
        c.addView(until);
        c = Ui.card(box);
        int f = prefs.filter(), n = prefs.apps().size();
        Ui.row(c, "Приложения", f == 0 || n == 0 ? "Через LastCall идут все" : (f == 1 ? "Только выбранные: " : "Все, кроме выбранных: ") + n, Ui.TEXT, () -> startActivity(new Intent(this, AppsActivity.class)));
        String m = prefs.mode();
        Ui.row(c, "Режим", m.equals("relay") ? "Только ретрансляторы" : m.equals("video") ? "Только видео" : "Автоматически: быстрый, а если не работает — видео", Ui.TEXT, this::mode);
        String vk = vkName();
        Ui.row(c, "Аккаунт VK", vk.isEmpty() ? "Не нужен, пока VK пускает гостей. Войти" : vk, Ui.TEXT, this::account);
        Ui.row(c, "Вставить новую ссылку", "Из буфера обмена", Ui.TEXT, this::paste);
        upd = Ui.card(box);
        refresh();
    }
    private void welcome() {
        dial = null;
        box.setGravity(Gravity.CENTER_VERTICAL);
        box.addView(Ui.title(this, "Подключение"));
        Ui.add(box, Ui.text(this, "Скопируйте ссылку, которую прислал бот или владелец, и вставьте её сюда. Она начинается с lastcall://", 16, Ui.SOFT), 10);
        Ui.add(box, Ui.button(this, "Вставить ссылку", true, this::paste), 22);
        Ui.add(box, Ui.button(this, "Ввести вручную", false, () -> {
            LinearLayout f = Ui.form(this);
            EditText e = Ui.field(f, "Ссылка", "", false);
            Ui.dialog(this, "Ссылка подключения").setView(f).setPositiveButton("Сохранить", (d, w) -> save(e.getText().toString())).setNegativeButton("Отмена", null).show();
        }), 10);
    }
    private String vkName() { try { return prefs.vk().isEmpty() ? "" : new org.json.JSONObject(prefs.vk()).optString("name", "Вход выполнен"); } catch (Exception e) { return ""; } }
    private void account() {
        if (!vkName().isEmpty()) { Ui.confirm(this, "Выйти из VK?", "Пока VK пускает гостей, подключение работает и без входа.", "Выйти", () -> { prefs.vk(""); app.lastcall.ui.VkLoginActivity.logout(); restart(); build(); }); return; }
        startActivityForResult(new Intent(this, app.lastcall.ui.VkLoginActivity.class), 3);
    }
    private void paste() {
        String t = Ui.clipboard(this);
        int i = t.indexOf("lastcall://");
        if (i < 0) { Ui.toast(this, "В буфере обмена нет ссылки lastcall://"); return; }
        String link = t.substring(i).split("\\s")[0];
        if (prefs.link().isEmpty()) save(link); else Ui.confirm(this, "Заменить подключение?", "Старая ссылка будет заменена.", "Заменить", () -> save(link));
    }
    private void mode() {
        String[] v = {"auto", "relay", "video"}, t = {"Автоматически", "Только ретрансляторы (быстрее)", "Только видео (запасной)"};
        int at = prefs.mode().equals("relay") ? 1 : prefs.mode().equals("video") ? 2 : 0;
        Ui.dialog(this, "Режим").setSingleChoiceItems(t, at, (d, w) -> { prefs.mode(v[w]); d.dismiss(); restart(); build(); }).show();
    }
    private void restart() { if (Tunnel.state.phase == Tunnel.ON || Tunnel.state.phase == Tunnel.BUSY) { Tunnel.stop(this); Ui.toast(this, "Подключитесь заново, чтобы применить"); } }

    private void toggle() {
        if (Tunnel.state.phase == Tunnel.ON || Tunnel.state.phase == Tunnel.BUSY) { Tunnel.stop(this); return; }
        if (Build.VERSION.SDK_INT >= 33 && checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != 0 && !getPreferences(0).getBoolean("asked", false)) {
            getPreferences(0).edit().putBoolean("asked", true).apply();
            requestPermissions(new String[]{Manifest.permission.POST_NOTIFICATIONS}, 1);
            return;
        }
        connect();
    }
    @Override public void onRequestPermissionsResult(int r, String[] p, int[] g) { connect(); }
    private void connect() {
        Intent i;
        try { i = VpnService.prepare(this); } catch (RuntimeException e) { Ui.toast(this, "На этом устройстве VPN недоступен"); return; }
        if (i != null) startActivityForResult(i, 2); else Tunnel.start(this);
    }
    @Override protected void onActivityResult(int r, int code, Intent d) {
        if (r == 3) {
            if (code != RESULT_OK || d == null) return;
            Ui.toast(this, "Проверяю вход в VK");
            String t = d.getStringExtra("token"); long uid = d.getLongExtra("uid", 0), exp = d.getLongExtra("expires", 0);
            new Thread(() -> {
                String res = Core.vkLogin(t, uid, exp);
                runOnUiThread(() -> {
                    try {
                        org.json.JSONObject j = new org.json.JSONObject(res);
                        if (j.has("ok")) { prefs.vk(j.getJSONObject("ok").toString()); Ui.toast(this, "Вход выполнен: " + vkName()); restart(); build(); }
                        else Ui.toast(this, j.optString("error"));
                    } catch (Exception e) { Ui.toast(this, "Не удалось войти в VK"); }
                });
            }).start();
            return;
        } if (r == 2 && code == RESULT_OK) Tunnel.start(this); else if (r == 2) Ui.toast(this, "Без разрешения на VPN подключиться нельзя"); }

    /** Вид файла для этого телефона: по папке, из которой загружена библиотека ядра. */
    private String kind() {
        String d = getApplicationInfo().nativeLibraryDir;
        return d.contains("arm64") ? "android-arm64" : d.contains("x86_64") ? "android-x86_64" : d.contains("arm") ? "android-armv7" : "android-arm64";
    }
    /** Версия на сервере новее нашей — или пусто. */
    private String offered() {
        try {
            org.json.JSONObject a = new org.json.JSONObject(prefs.serverApps()).optJSONObject(kind());
            String v = a == null ? "" : a.optString("version");
            return !v.isEmpty() && app.lastcall.ui.Update.newer(v, app.lastcall.ui.Update.version(this)) ? v : "";
        } catch (Exception e) { return ""; }
    }
    private void update() {
        Tunnel.State s = Tunnel.state;
        if (s.downloading) return;
        if (s.dlReady != null && s.dlReady.isFile()) { app.lastcall.ui.Update.install(this, s.dlReady); return; }
        if (s.phase != Tunnel.ON) { Ui.toast(this, "Обновление скачивается через LastCall: сначала подключитесь"); return; }
        java.io.File f = new java.io.File(app.lastcall.ui.Update.dir(this), "LastCall-" + offered() + ".apk");
        s.dlError = ""; s.dlDone = 0; s.dlTotal = 0;
        if (!Core.download(kind(), f.getPath())) { Ui.toast(this, "Сначала подключитесь"); return; }
        s.downloading = true;
        refresh();
    }
    private void refresh() {
        if (dial == null) return;
        Tunnel.State s = Tunnel.state;
        if (upd != null) {
            upd.removeAllViews();
            String v = offered();
            upd.setVisibility(v.isEmpty() ? View.GONE : View.VISIBLE);
            if (!v.isEmpty()) {
                String sub = s.downloading ? "Скачиваем: " + (s.dlTotal > 0 ? s.dlDone * 100 / s.dlTotal + " %" : "начинаем") : s.dlReady != null && s.dlReady.isFile() ? "Скачано. Нажмите, чтобы установить" : !s.dlError.isEmpty() ? "Не получилось: " + s.dlError + ". Нажмите, чтобы повторить" : "Сейчас " + app.lastcall.ui.Update.version(this) + ". Нажмите, чтобы скачать через LastCall";
                Ui.row(upd, "Обновление до " + v, sub, Ui.GOOD, this::update);
            }
            // Скачали, пока экран открыт, — сразу предлагаем установить.
            if (s.dlReady != null && s.dlReady.isFile() && !shownInstall) { shownInstall = true; app.lastcall.ui.Update.install(this, s.dlReady); }
        }
        dial.phase(s.phase);
        status.setText(s.phase == Tunnel.OFF ? "Не подключено" : s.text);
        status.setTextColor(s.phase == Tunnel.ON ? Ui.GOOD : s.phase == Tunnel.DENIED ? Ui.BAD : Ui.TEXT);
        detail.setText(s.phase != Tunnel.ON ? "" : (s.mode.equals("video") ? "Видео" : "Ретрансляторы, " + Ui.plural(s.links, "канал", "канала", "каналов")) + (s.rtt > 0 && s.rtt < 9000 ? ", " + s.rtt + " мс" : "") + "\nПринято " + Ui.size(s.rx) + ", отправлено " + Ui.size(s.tx));
        long u = prefs.until(), left = u - System.currentTimeMillis() / 1000;
        until.setText(u == 0 ? "Срок появится после подключения" : left < 0 ? "Подписка закончилась" : "Подписка до " + Ui.date(u) + (left < 4 * 86400 ? "\nОсталось " + Ui.plural(Math.max(1, (left + 43200) / 86400), "день", "дня", "дней") : ""));
        if (u == 0 && s.phase == Tunnel.ON) until.setText("Доступ бессрочный");
        until.setTextColor(u != 0 && left < 4 * 86400 ? Ui.WARN : Ui.TEXT);
    }
}
