package app.lastcall.client;

import android.content.Context;
import android.content.SharedPreferences;
import android.provider.Settings;
import java.security.MessageDigest;
import java.util.HashSet;
import java.util.Set;

/** Настройки в закрытом хранилище приложения. */
final class Prefs {
    private final SharedPreferences p;
    private final Context c;
    Prefs(Context c) { this.c = c.getApplicationContext(); p = c.getSharedPreferences("lastcall", Context.MODE_PRIVATE); }
    String link() { return p.getString("link", ""); }
    void link(String v) { p.edit().putString("link", v).remove("calls").putLong("until", 0).apply(); }
    String key() {
        String k = p.getString("key", "");
        if (k.isEmpty()) { k = Core.newKey(); p.edit().putString("key", k).commit(); }
        return k;
    }
    /** Свежие приглашения в звонки: старые в ссылке могли закрыться. */
    String calls() { return p.getString("calls", "[]"); }
    void calls(String v) { p.edit().putString("calls", v).apply(); }
    /** Что лежит на сервере для скачивания: JSON вида {"android-arm64": {"version": …}}. */
    String serverApps() { return p.getString("server_apps", "{}"); }
    void serverApps(String v) { p.edit().putString("server_apps", v).apply(); }
    long until() { return p.getLong("until", 0); }
    void until(long v) { p.edit().putLong("until", v).apply(); }
    /** Аккаунт VK (JSON ядра) или пусто. */
    String vk() { return p.getString("vk", ""); }
    void vk(String v) { p.edit().putString("vk", v).apply(); }
    String mode() { return p.getString("mode", "auto"); }
    void mode(String v) { p.edit().putString("mode", v).apply(); }
    /** 0 — все приложения, 1 — только выбранные, 2 — все, кроме выбранных. */
    int filter() { return p.getInt("filter", 0); }
    void filter(int v) { p.edit().putInt("filter", v).apply(); }
    Set<String> apps() { return new HashSet<>(p.getStringSet("apps", new HashSet<>())); }
    void apps(Set<String> v) { p.edit().putStringSet("apps", new HashSet<>(v)).apply(); }
    /** Необратимая метка телефона: сервер по ней не даёт брать пробный период дважды. */
    String hardware() {
        String id = Settings.Secure.getString(c.getContentResolver(), Settings.Secure.ANDROID_ID);
        if (id == null) return "";
        try {
            StringBuilder s = new StringBuilder();
            for (byte b : MessageDigest.getInstance("SHA-256").digest(("lastcall:" + id).getBytes())) s.append(String.format("%02x", b));
            return s.substring(0, 32);
        } catch (Exception e) { return ""; }
    }
}
