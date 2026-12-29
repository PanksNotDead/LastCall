package app.lastcall.admin;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Intent;
import android.os.Bundle;
import android.text.InputType;
import android.view.Gravity;
import android.view.View;
import android.view.WindowManager;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.TextView;
import app.lastcall.ui.Ui;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.SynchronousQueue;
import java.util.function.Consumer;
import org.json.JSONArray;
import org.json.JSONObject;

/** Приложение владельца: клиенты, оплаты, сервер. */
public final class AdminActivity extends Activity {
    private static final int USERS = 0, MONEY = 1, SERVER = 2;
    private final ExecutorService work = Executors.newSingleThreadExecutor();
    private Api api;
    private JSONObject state;
    private int tab = USERS;
    private long user;
    private String filter = "", problem = "";
    private boolean loading;

    @Override protected void onCreate(Bundle b) {
        super.onCreate(b);
        // На экране бывают ссылки доступа и пароль VPS: в снимки и список недавних приложений они не попадают.
        if ((getApplicationInfo().flags & android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE) == 0) getWindow().setFlags(WindowManager.LayoutParams.FLAG_SECURE, WindowManager.LayoutParams.FLAG_SECURE);
        String l = getPreferences(0).getString("link", "");
        if (!l.isEmpty()) try { api = new Api(l); } catch (Exception ignored) { }
        draw();
    }
    @Override protected void onStart() { super.onStart(); load(); }
    @Override protected void onDestroy() { work.shutdownNow(); super.onDestroy(); }
    @Override protected void onActivityResult(int r, int code, Intent d) {
        if (r != 7 || code != RESULT_OK || d == null) return;
        Ui.toast(this, "Проверяю вход в VK");
        act("Вход в VK выполнен", op("vk_login", "token", d.getStringExtra("token"), "uid", d.getLongExtra("uid", 0), "expires", d.getLongExtra("expires", 0)));
    }
    @SuppressWarnings("deprecation")
    @Override public void onBackPressed() { if (user != 0) { user = 0; draw(); } else super.onBackPressed(); }

    // ── Связь ──
    private static JSONObject op(String name, Object... kv) { try { JSONObject j = new JSONObject().put("op", name); for (int i = 0; i < kv.length; i += 2) j.put((String) kv[i], kv[i + 1]); return j; } catch (Exception e) { throw new IllegalStateException(e); } }
    private void ask(JSONObject body, Consumer<Object> done) {
        Api a = api;
        work.execute(() -> {
            try { Object r = a.call(body); runOnUiThread(() -> { if (!isDestroyed()) done.accept(r); }); }
            catch (Exception e) { runOnUiThread(() -> { if (!isDestroyed()) Ui.toast(this, String.valueOf(e.getMessage())); }); }
        });
    }
    private void act(String done, JSONObject body) { ask(body, r -> { Ui.toast(this, r instanceof String ? (String) r : done); load(); }); }
    private void load() {
        if (api == null || loading) return;
        loading = true;
        Api a = api;
        work.execute(() -> {
            JSONObject s = null; String err = "";
            try { s = (JSONObject) a.call(op("state")); } catch (Exception e) { err = String.valueOf(e.getMessage()); }
            JSONObject r = s; String m = err;
            runOnUiThread(() -> { loading = false; if (isDestroyed()) return; if (r != null) state = r; problem = m; draw(); });
        });
    }

    // ── Каркас ──
    private LinearLayout box;
    private int scroll() { return box != null && box.getParent() instanceof View ? ((View) box.getParent()).getScrollY() : 0; }
    private int drawnTab = -1; private long drawnUser = -1;
    private void draw() {
        int y = drawnTab == tab && drawnUser == user ? scroll() : 0;
        drawnTab = tab; drawnUser = user;
        box = Ui.screen(this);
        if (api == null) { setup(); return; }
        if (state == null) {
            box.addView(Ui.title(this, "LastCall Admin"));
            Ui.add(box, Ui.text(this, problem.isEmpty() ? "Загружаю данные с " + api.host : problem, 16, problem.isEmpty() ? Ui.SOFT : Ui.BAD), 12);
            if (!problem.isEmpty()) { Ui.add(box, Ui.button(this, "Повторить", true, () -> { problem = ""; draw(); load(); }), 18); Ui.add(box, Ui.button(this, "Указать другой сервер", false, this::forget), 10); }
            return;
        }
        if (user != 0) { person(); }
        else {
            tabs();
            if (!problem.isEmpty()) Ui.add(box, Ui.text(this, problem + ". Показаны прежние данные", 14, Ui.WARN), 12);
            if (tab == USERS) users(); else if (tab == MONEY) money(); else server();
        }
        View s = (View) box.getParent();
        s.post(() -> s.scrollTo(0, y));
    }
    private void tabs() {
        LinearLayout l = new LinearLayout(this);
        int n = arr("pending").length();
        String[] t = {"Клиенты", n > 0 ? "Оплаты (" + n + ")" : "Оплаты", "Сервер"};
        for (int i = 0; i < 3; i++) {
            int k = i;
            TextView b = Ui.button(this, t[i], tab == i, () -> { tab = k; draw(); load(); });
            b.setSelected(tab == i);
            LinearLayout.LayoutParams p = new LinearLayout.LayoutParams(0, -2, 1);
            if (i > 0) p.leftMargin = Ui.dp(this, 8);
            l.addView(b, p);
        }
        box.addView(l);
    }
    private JSONArray arr(String k) { JSONArray a = state.optJSONArray(k); return a == null ? new JSONArray() : a; }
    private JSONObject find(long id) { JSONArray a = arr("users"); for (int i = 0; i < a.length(); i++) if (a.optJSONObject(i).optLong("id") == id) return a.optJSONObject(i); return null; }
    private long now() { return state.optLong("now"); }
    static String rub(long k) { return k % 100 == 0 ? k / 100 + " ₽" : String.format("%d,%02d ₽", k / 100, Math.abs(k % 100)); }
    private long price(long devices) { JSONObject s = state.optJSONObject("settings"); return (Long.parseLong(s.optString("price_first", "0")) + Long.parseLong(s.optString("price_more", "0")) * (devices - 1)) * 100; }

    // ── Первый запуск ──
    private void setup() {
        box.addView(Ui.title(this, "LastCall Admin"));
        Ui.add(box, Ui.text(this, "Установите сервер на чистый VPS с Debian 11+ или Ubuntu 20.04+. Пароль нужен один раз и не сохраняется.", 16, Ui.SOFT), 10);
        Ui.add(box, Ui.button(this, "Установить сервер", true, () -> install("")), 20);
        Ui.add(box, Ui.button(this, "Сервер уже есть: вставить ссылку владельца", false, () -> connect(Ui.clipboard(this))), 10);
    }
    private void connect(String link) {
        int i = link.indexOf("lastcalladmin://");
        try { api = new Api(i < 0 ? link : link.substring(i).split("\\s")[0]); } catch (Exception e) { Ui.toast(this, e.getMessage()); return; }
        getPreferences(0).edit().putString("link", i < 0 ? link : link.substring(i).split("\\s")[0]).apply();
        state = null; problem = ""; tab = USERS; user = 0;
        draw(); load();
    }
    private void forget() { Ui.confirm(this, "Отключить сервер от приложения?", "Сам сервер продолжит работать. Чтобы вернуться, понадобится ссылка владельца.", "Отключить", () -> { getPreferences(0).edit().remove("link").apply(); api = null; state = null; draw(); }); }

    private void install(String host) {
        LinearLayout f = Ui.form(this);
        EditText h = Ui.field(f, "IP-адрес VPS", host, false), p = Ui.field(f, "Порт SSH", "22", true), u = Ui.field(f, "Логин", "root", false), w = Ui.field(f, "Пароль", "", false);
        w.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD);
        Ui.dialog(this, host.isEmpty() ? "Установка сервера" : "Обновление сервера").setView(f).setNegativeButton("Отмена", null).setPositiveButton("Начать", (d, x) -> {
            String a = h.getText().toString().trim(), l = u.getText().toString().trim();
            if (!a.matches("[A-Za-z0-9.-]{3,}") || !l.matches("[a-z_][a-z0-9_-]*")) { Ui.toast(this, "Проверьте адрес и логин"); return; }
            int port; try { port = Integer.parseInt(p.getText().toString()); } catch (NumberFormatException e) { port = 22; }
            progress(a, port, l, w.getText().toString());
        }).show();
    }
    private void progress(String host, int port, String login, String password) {
        LinearLayout f = Ui.form(this);
        TextView t = Ui.text(this, "", 14, Ui.SOFT);
        f.addView(t);
        AlertDialog d = Ui.dialog(this, "Устанавливаю сервер").setView(f).setCancelable(false).show();
        new Thread(() -> {
            try {
                String link = Installer.install(getApplicationContext(), host, port, login, password, this::trust, s -> runOnUiThread(() -> t.append(s + "\n")));
                runOnUiThread(() -> { d.dismiss(); connect(link); Ui.toast(this, "Сервер готов"); });
            } catch (Exception e) { runOnUiThread(() -> { d.dismiss(); if (!isDestroyed()) Ui.dialog(this, "Не получилось").setMessage(String.valueOf(e.getMessage())).setPositiveButton("Понятно", null).show(); }); }
        }).start();
    }
    private boolean trust(String message) {
        java.util.regex.Matcher m = java.util.regex.Pattern.compile("SHA256:\\S+").matcher(message);
        String print = m.find() ? m.group() : message;
        SynchronousQueue<Boolean> q = new SynchronousQueue<>();
        runOnUiThread(() -> Ui.dialog(this, "Это ваш VPS?").setMessage("Ключ сервера:\n" + print + "\n\nЕсли хостинг показывает отпечаток ключа, сравните их. Пароль будет отправлен только после согласия.").setCancelable(false)
            .setPositiveButton("Продолжить", (d, w) -> new Thread(() -> give(q, true)).start()).setNegativeButton("Отмена", (d, w) -> new Thread(() -> give(q, false)).start()).show());
        try { return q.take(); } catch (InterruptedException e) { return false; }
    }
    private static void give(SynchronousQueue<Boolean> q, boolean v) { try { q.put(v); } catch (InterruptedException ignored) { } }

    // ── Клиенты ──
    private String access(JSONObject u) {
        if (u.optBoolean("blocked")) return "Заблокирован";
        if (u.optBoolean("free")) return "Бесплатно, бессрочно";
        long until = u.optLong("until"), credit = u.optLong("credit_until");
        if (until > now()) return "До " + Ui.date(until);
        if (credit > now()) return "Ждёт проверки оплаты";
        return until > 0 ? "Закончилась " + Ui.date(until) : "Ещё не платил";
    }
    private void users() {
        Ui.add(box, Ui.button(this, "Добавить клиента", false, this::newUser), 14);
        JSONArray a = arr("users");
        if (a.length() == 0) { Ui.add(box, Ui.text(this, "Клиентов пока нет. Добавьте того, кто платит наличными или пользуется бесплатно. Остальные появятся сами, когда откроют бота.", 16, Ui.SOFT), 18); return; }
        EditText e = Ui.field(box, "Поиск по имени", filter, false);
        LinearLayout list = Ui.card(box);
        Runnable fill = () -> {
            list.removeAllViews();
            int n = 0;
            for (int i = 0; i < a.length(); i++) {
                JSONObject u = a.optJSONObject(i);
                if (!(u.optString("name") + " " + u.optString("note")).toLowerCase().contains(filter.toLowerCase())) continue;
                int on = 0; JSONArray ds = u.optJSONArray("list");
                for (int k = 0; k < ds.length(); k++) if (ds.optJSONObject(k).optBoolean("online")) on++;
                long id = u.optLong("id");
                Ui.row(list, u.optString("name"), access(u) + (on > 0 ? ", сейчас в сети" : ""), u.optBoolean("active") ? Ui.TEXT : Ui.SOFT, () -> { user = id; draw(); });
                n++;
            }
            if (n == 0) list.addView(Ui.text(this, "Никого не нашлось", 16, Ui.SOFT));
        };
        e.addTextChangedListener(new android.text.TextWatcher() {
            @Override public void beforeTextChanged(CharSequence s, int x, int y, int z) { }
            @Override public void onTextChanged(CharSequence s, int x, int y, int z) { filter = s.toString(); fill.run(); }
            @Override public void afterTextChanged(android.text.Editable s) { }
        });
        fill.run();
    }
    private void newUser() {
        LinearLayout f = Ui.form(this);
        EditText n = Ui.field(f, "Имя", "", false);
        boolean[] free = {false};
        Ui.toggle(f, "Бесплатно и бессрочно", false, v -> free[0] = v);
        Ui.dialog(this, "Новый клиент").setView(f).setNegativeButton("Отмена", null).setPositiveButton("Добавить", (d, w) -> ask(op("user_add", "name", n.getText().toString(), "free", free[0]), r -> { user = ((JSONObject) r).optLong("id"); load(); })).show();
    }
    private void person() {
        JSONObject u = find(user);
        box.addView(Ui.button(this, "Назад к списку", false, () -> { user = 0; draw(); }));
        if (u == null) { Ui.add(box, Ui.text(this, "Загружаю", 16, Ui.SOFT), 16); return; }
        long id = user;
        Ui.add(box, Ui.title(this, u.optString("name")), 18);
        String sub = access(u) + "\nОплачено устройств: " + u.optLong("devices") + (u.optLong("balance") != 0 ? "\nБаланс: " + rub(u.optLong("balance")) : "") + (u.optLong("tg") != 0 ? "\nTelegram привязан " + u.optString("note") : "\nБез Telegram") + (u.optLong("ref_by") != 0 && find(u.optLong("ref_by")) != null ? "\nПришёл от: " + find(u.optLong("ref_by")).optString("name") : "");
        if (!u.optString("payer").isEmpty()) sub += "\nВ банке: " + u.optString("payer");
        Ui.add(box, Ui.text(this, sub, 16, Ui.SOFT), 6);
        if (!u.optBoolean("free")) Ui.add(box, Ui.button(this, "Получил наличные", true, () -> cash(u)), 16);

        LinearLayout c = Ui.card(box);
        c.addView(Ui.head(this, "Телефоны"));
        JSONArray ds = u.optJSONArray("list");
        // Показываем столько мест, сколько оплачено. Лишние места (после уменьшения) сервер хранит,
        // чтобы при возврате устройства старая ссылка снова заработала, но здесь они не мешают.
        int paid = (int) Math.min(ds.length(), Math.max(1, u.optLong("devices")));
        for (int i = 0; i < paid; i++) {
            JSONObject d = ds.optJSONObject(i);
            String name = d.optBoolean("bound") ? (d.optString("name").isEmpty() ? "Телефон" : d.optString("name")) : "Свободное место";
            String info = d.optBoolean("online") ? "В сети, каналов: " + d.optLong("links") : d.optLong("seen") > 0 ? "Был в сети " + Ui.date(d.optLong("seen")) : u.optBoolean("active") ? "Ещё не подключался" : "Нет доступа";
            Ui.row(c, name, info + (d.optLong("rx") + d.optLong("tx") > 0 ? "\nТрафик: " + Ui.size(d.optLong("rx") + d.optLong("tx")) : ""), Ui.TEXT, () -> device(d));
        }
        if (ds.length() > paid) Ui.add(c, Ui.text(this, "Ещё мест сохранено про запас: " + (ds.length() - paid) + ". Вернутся, если добавить устройства.", 13, Ui.SOFT), 8);

        c = Ui.card(box);
        c.addView(Ui.head(this, "Управление"));
        Ui.row(c, "Изменить срок", u.optBoolean("free") ? "Бессрочно" : "Сейчас: " + access(u), Ui.TEXT, () -> shift(u));
        Ui.row(c, "Число устройств", "Без изменения срока", Ui.TEXT, () -> number("Число устройств", "От 1 до 20", String.valueOf(u.optLong("devices")), n -> act("Сохранено", op("user_devices", "id", id, "devices", n))));
        Ui.row(c, "Изменить баланс", "В рублях", Ui.TEXT, () -> number("Изменить баланс", "Рублей (можно с минусом)", "50", n -> act("Баланс изменён", op("user_balance", "id", id, "rubles", n))));
        if (u.optLong("tg") == 0) Ui.row(c, "Привязать Telegram", "Ссылка, которую нужно открыть клиенту", Ui.TEXT, () -> ask(op("user_tg", "id", id), r -> share((String) r)));
        Ui.row(c, "Имя отправителя в банке", u.optString("payer").isEmpty() ? "Не указано" : u.optString("payer"), Ui.TEXT, () -> { LinearLayout f = Ui.form(this); EditText e = Ui.field(f, "Например: Иван П.", u.optString("payer"), false); Ui.dialog(this, "Имя отправителя").setView(f).setNegativeButton("Отмена", null).setPositiveButton("Сохранить", (d, w) -> act("Сохранено", op("user_payer", "id", id, "payer", e.getText().toString()))).show(); });
        Ui.row(c, "Переименовать", null, Ui.TEXT, () -> { LinearLayout f = Ui.form(this); EditText e = Ui.field(f, "Имя", u.optString("name"), false); Ui.dialog(this, "Имя клиента").setView(f).setNegativeButton("Отмена", null).setPositiveButton("Сохранить", (d, w) -> act("Сохранено", op("user_edit", "id", id, "name", e.getText().toString()))).show(); });
        Ui.row(c, "Разрешить повторный пробный период", "Если телефон раньше был у другого клиента", Ui.TEXT, () -> act("Разрешено", op("user_unlock", "id", id)));
        Ui.toggle(c, "Бесплатно и бессрочно", u.optBoolean("free"), v -> act("Сохранено", op("user_edit", "id", id, "free", v)));
        Ui.toggle(c, "Заблокировать", u.optBoolean("blocked"), v -> act("Сохранено", op("user_edit", "id", id, "blocked", v)));
        Ui.row(c, "Удалить клиента", null, Ui.BAD, () -> Ui.confirm(this, "Удалить клиента?", u.optString("name") + " потеряет доступ, баланс и историю. Отменить это нельзя.", "Удалить", () -> { user = 0; act("Удалён", op("user_delete", "id", id)); }));
    }
    /** Срок: на месяц вперёд, до выбранной даты или на своё число дней. */
    private void shift(JSONObject u) {
        long id = u.optLong("id");
        String[] t = {"+1 месяц", "До даты…", "Своё число дней…"};
        Ui.dialog(this, "Изменить срок").setItems(t, (x, w) -> {
            if (w == 0) act("Срок продлён на месяц", op("user_months", "id", id, "months", 1));
            else if (w == 1) {
                long now = System.currentTimeMillis() / 1000, until = Math.max(u.optLong("until"), now);
                java.util.TimeZone msk = java.util.TimeZone.getTimeZone("Europe/Moscow");
                java.util.Calendar cal = java.util.Calendar.getInstance(msk);
                cal.setTimeInMillis(until * 1000);
                android.app.DatePickerDialog dp = new android.app.DatePickerDialog(this, (v, y, m, dd) -> {
                    java.util.Calendar to = java.util.Calendar.getInstance(msk);
                    to.setTimeInMillis(until * 1000);
                    to.set(y, m, dd);
                    act("Срок: до " + String.format(java.util.Locale.ROOT, "%02d.%02d.%d", dd, m + 1, y), op("user_until", "id", id, "until", to.getTimeInMillis() / 1000));
                }, cal.get(java.util.Calendar.YEAR), cal.get(java.util.Calendar.MONTH), cal.get(java.util.Calendar.DAY_OF_MONTH));
                dp.getDatePicker().setMinDate(System.currentTimeMillis() - 86400000L);
                dp.show();
            } else number("Сколько дней добавить?", "Дней (с минусом — убавить)", "7", n -> act("Срок изменён", op("user_shift", "id", id, "days", n)));
        }).show();
    }
    private void device(JSONObject d) {
        long id = d.optLong("id");
        String[] t = {"Показать QR-код и ссылку", "Подключить другой телефон"};
        Ui.dialog(this, "Телефон").setItems(t, (x, w) -> {
            if (w == 0) ask(op("device_link", "id", id), r -> link((JSONObject) r));
            else Ui.confirm(this, "Освободить место?", "Текущий телефон отключится, старая ссылка перестанет работать.", "Освободить", () -> act("Готово, выдайте новую ссылку", op("device_reset", "id", id)));
        }).show();
    }
    private void link(JSONObject r) {
        LinearLayout f = Ui.form(this);
        Ui.add(f, new Qr(this, r.optJSONArray("qr")), 8);
        Ui.add(f, Ui.text(this, "Наведите камеру телефона клиента. На нём уже должно стоять приложение LastCall.", 14, Ui.SOFT), 10);
        Ui.dialog(this, "Подключение телефона").setView(f).setPositiveButton("Отправить", (d, w) -> share(r.optString("link"))).setNeutralButton("Копировать", (d, w) -> Ui.copy(this, r.optString("link"))).setNegativeButton("Закрыть", null).show();
    }
    private void share(String t) { startActivity(Intent.createChooser(new Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, t), "Отправить")); }
    private void number(String title, String label, String value, Consumer<Long> f) {
        LinearLayout l = Ui.form(this);
        EditText e = Ui.field(l, label, value, true);
        e.setInputType(InputType.TYPE_CLASS_NUMBER | InputType.TYPE_NUMBER_FLAG_SIGNED);
        Ui.dialog(this, title).setView(l).setNegativeButton("Отмена", null).setPositiveButton("Сохранить", (d, w) -> { try { f.accept(Long.parseLong(e.getText().toString().trim())); } catch (NumberFormatException x) { Ui.toast(this, "Нужно целое число"); } }).show();
    }
    private void cash(JSONObject u) {
        LinearLayout f = Ui.form(this);
        EditText m = Ui.field(f, "Месяцев", "1", true), n = Ui.field(f, "Устройств", String.valueOf(u.optLong("devices")), true);
        TextView sum = Ui.head(this, "");
        Ui.add(f, sum, 14);
        Runnable calc = () -> { try { sum.setText("К получению: " + rub(price(Long.parseLong(n.getText().toString())) * Long.parseLong(m.getText().toString()))); } catch (NumberFormatException e) { sum.setText(""); } };
        android.text.TextWatcher t = new android.text.TextWatcher() { @Override public void beforeTextChanged(CharSequence s, int a, int b, int c) { } @Override public void onTextChanged(CharSequence s, int a, int b, int c) { calc.run(); } @Override public void afterTextChanged(android.text.Editable s) { } };
        m.addTextChangedListener(t); n.addTextChangedListener(t); calc.run();
        Ui.dialog(this, u.optString("name")).setView(f).setNegativeButton("Отмена", null).setPositiveButton("Деньги получены", (d, w) -> { try { act("Подписка продлена", op("user_cash", "id", u.optLong("id"), "months", Long.parseLong(m.getText().toString()), "devices", Long.parseLong(n.getText().toString()))); } catch (NumberFormatException e) { Ui.toast(this, "Укажите срок и число устройств"); } }).show();
    }

    // ── Оплаты ──
    private String who(long id) { JSONObject u = find(id); return u == null ? "Удалённый клиент" : u.optString("name"); }
    private static String order(JSONObject p) { return Ui.plural(p.optLong("months"), "месяц", "месяца", "месяцев") + ", " + Ui.plural(p.optLong("devices"), "устройство", "устройства", "устройств"); }
    private void money() {
        JSONArray a = arr("pending");
        if (a.length() == 0) Ui.add(box, Ui.text(this, "Нет оплат, которые ждут проверки", 16, Ui.SOFT), 18);
        for (int i = 0; i < a.length(); i++) {
            JSONObject p = a.optJSONObject(i);
            long id = p.optLong("id");
            LinearLayout c = Ui.card(box);
            c.addView(Ui.title(this, rub(p.optLong("amount"))));
            JSONObject pu = find(p.optLong("user"));
            String payer = pu == null ? "" : pu.optString("payer");
            Ui.add(c, Ui.text(this, (payer.isEmpty() ? "" : "От: " + payer + "\n") + who(p.optLong("user")) + "\n" + order(p) + (p.optBoolean("credit") ? "\nДоступ открыт на время проверки" : ""), 16, Ui.SOFT), 4);
            Ui.add(c, Ui.pair(this, Ui.button(this, "Подтвердить", true, () -> act("Подтверждено", op("pay_confirm", "id", id))), Ui.button(this, "Не пришло", false, () -> Ui.confirm(this, "Перевод не пришёл?", "Доступ на время проверки сразу закроется.", "Не пришло", () -> act("Отклонено", op("pay_reject", "id", id))))), 14);
        }
        JSONArray h = arr("payments");
        LinearLayout c = null;
        for (int i = 0; i < h.length(); i++) {
            JSONObject p = h.optJSONObject(i);
            String s = p.optString("status");
            if (s.equals("claimed")) continue;
            if (c == null) { c = Ui.card(box); c.addView(Ui.head(this, "История")); }
            String kind = p.optString("kind").equals("cash") ? "наличные" : p.optString("kind").equals("balance") ? "с баланса" : "СБП";
            String st = s.equals("confirmed") ? "" : s.equals("refunded") ? ", возвращено" : ", не пришло";
            long id = p.optLong("id"), sum = p.optLong("amount") + p.optLong("from_balance");
            Ui.row(c, rub(sum) + ", " + who(p.optLong("user")), Ui.date(p.optLong("decided")) + ", " + kind + ", " + order(p) + st, s.equals("confirmed") ? Ui.TEXT : Ui.SOFT, s.equals("confirmed") ? () -> Ui.confirm(this, "Вернуть на баланс?", rub(sum) + " вернутся на баланс клиента, а срок сократится.", "Вернуть", () -> act("Возвращено", op("pay_refund", "id", id))) : null);
        }
    }

    // ── Сервер ──
    /** Скачивает APK админки с сервера и открывает установщик. */
    private void updateSelf(String v) {
        Ui.toast(this, "Скачиваю админку " + v);
        ask(op("app_get", "kind", "admin"), r -> {
            try {
                byte[] b = android.util.Base64.decode(((JSONObject) r).optString("data"), android.util.Base64.DEFAULT);
                java.io.File f = new java.io.File(app.lastcall.ui.Update.dir(this), "LastCall-Admin-" + v + ".apk");
                try (java.io.FileOutputStream o = new java.io.FileOutputStream(f)) { o.write(b); }
                app.lastcall.ui.Update.install(this, f);
            } catch (Exception e) { Ui.toast(this, "Не удалось сохранить файл"); }
        });
    }
    private void server() {
        JSONObject s = state.optJSONObject("server"), set = state.optJSONObject("settings");
        int on = 0; JSONArray us = arr("users");
        for (int i = 0; i < us.length(); i++) { JSONArray d = us.optJSONObject(i).optJSONArray("list"); for (int k = 0; k < d.length(); k++) if (d.optJSONObject(k).optBoolean("online")) on++; }
        LinearLayout c = Ui.card(box);
        c.addView(Ui.head(this, "Состояние"));
        Ui.add(c, Ui.text(this, "Сейчас в сети: " + on + "\nЗвонков открыто: " + s.optLong("rooms") + " из " + s.optLong("rooms_all") + "\nПамять: сервер занимает " + s.optLong("mem_self") + " МБ, свободно " + s.optLong("mem_free") + " из " + s.optLong("mem_total") + " МБ\nНагрузка: " + s.optString("load") + "\nВерсия " + s.optString("version") + ", " + api.host, 16, Ui.SOFT), 6);

        c = Ui.card(box);
        c.addView(Ui.head(this, "Telegram-бот"));
        String bot = s.optString("bot");
        Ui.add(c, Ui.text(this, bot.isEmpty() ? (set.optString("bot_token").isEmpty() ? "Создайте бота у @BotFather и вставьте сюда его токен." : "Бот не отвечает. Проверьте токен.") : "Работает: @" + bot, 16, bot.isEmpty() ? Ui.WARN : Ui.SOFT), 6);
        if (!bot.isEmpty() && !s.optBoolean("bot_admin")) Ui.add(c, Ui.button(this, "Стать владельцем в боте", true, () -> { try { startActivity(new Intent(Intent.ACTION_VIEW, android.net.Uri.parse("https://t.me/" + bot + "?start=admin_" + s.optString("admin_code")))); } catch (android.content.ActivityNotFoundException e) { Ui.toast(this, "Telegram не установлен"); } }), 12);

        c = Ui.card(box);
        c.addView(Ui.head(this, "Аккаунт VK"));
        JSONObject vk = s.optJSONObject("vk");
        boolean byAccount = s.optString("rooms_mode").equals("account");
        Ui.add(c, Ui.text(this, vk == null ? "Не выполнен. Нужен, если VK закроет гостевой вход: тогда сервер сам начнёт создавать звонки через аккаунт." : "Вход выполнен: " + vk.optString("name") + "\nЕсли VK закроет гостевой вход, сервер сам перейдёт на аккаунт.", 16, Ui.SOFT), 6);
        if (vk == null) Ui.add(c, Ui.button(this, "Войти в VK", true, () -> startActivityForResult(new Intent(this, app.lastcall.ui.VkLoginActivity.class), 7)), 12);
        else {
            Ui.toggle(c, "Создавать новые звонки через аккаунт сразу", byAccount, v -> act("Сохранено", op("rooms_mode", "mode", v ? "account" : "guest")));
            Ui.row(c, "Войти заново", "Если вход устарел или нужен другой аккаунт", Ui.TEXT, () -> startActivityForResult(new Intent(this, app.lastcall.ui.VkLoginActivity.class), 7));
            Ui.row(c, "Выйти из VK", "Звонки снова будут создаваться только гостем", Ui.BAD, () -> Ui.confirm(this, "Выйти из VK?", "Звонки, созданные аккаунтом, перестанут обновляться.", "Выйти", () -> { app.lastcall.ui.VkLoginActivity.logout(); act("Вы вышли", op("vk_logout")); }));
        }

        c = Ui.card(box);
        c.addView(Ui.head(this, "Настройки"));
        String[][] f = {{"bot_token", "Токен бота"}, {"admin_names", "Владельцы в боте: @имя (можно несколько через запятую)"}, {"support", "Поддержка: @имя в Telegram"}, {"sbp_bank", "Банк для перевода по СБП"}, {"sbp_name", "Получатель, как в банке (необязательно)"}, {"price_first", "Первое устройство, ₽ в месяц"}, {"price_more", "Каждое следующее, ₽ в месяц"}, {"max_devices", "Устройств в боте, не больше"}, {"trial_days", "Пробный период, дней (0 — выключен)"}, {"credit_hours", "Доступ после «Я оплатил», часов (0 — выключен)"}, {"ref_inviter_days", "Пригласившему за друга, дней"}, {"ref_days", "Другу по приглашению, дней"}};
        EditText[] e = new EditText[f.length];
        for (int i = 0; i < f.length; i++) { e[i] = Ui.field(c, f[i][1], set.optString(f[i][0]), i >= 5); if (i == 0) e[i].setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD); }
        boolean[] ref = {set.optString("ref_on").equals("1")};
        Ui.toggle(c, "Приглашения друзей", ref[0], v -> ref[0] = v);
        Ui.add(c, Ui.button(this, "Сохранить настройки", true, () -> {
            try { JSONObject j = new JSONObject().put("ref_on", ref[0] ? "1" : "0"); for (int i = 0; i < f.length; i++) j.put(f[i][0], e[i].getText().toString()); act("Сохранено", op("settings", "set", j)); } catch (org.json.JSONException x) { Ui.toast(this, "Не удалось сохранить"); }
        }), 16);

        c = Ui.card(box);
        c.addView(Ui.head(this, "Приложения для клиентов"));
        JSONArray apps = s.optJSONArray("apps");
        StringBuilder list = new StringBuilder();
        String adminNew = "";
        for (int i = 0; apps != null && i < apps.length(); i++) {
            JSONObject a = apps.optJSONObject(i);
            String k = a.optString("kind"), t = k.equals("android-arm64") ? "Android" : k.equals("android-armv7") ? "Android, старые" : k.equals("android-x86_64") ? "Android x86" : k.equals("windows") ? "Windows" : "Админка";
            list.append(list.length() > 0 ? "\n" : "").append(t).append(": ").append(a.optString("version")).append(", ").append(Ui.size(a.optLong("size")));
            if (k.equals("admin") && app.lastcall.ui.Update.newer(a.optString("version"), app.lastcall.ui.Update.version(this))) adminNew = a.optString("version");
        }
        Ui.add(c, Ui.text(this, (list.length() == 0 ? "Пока ничего нет." : list) + "\n\nЧтобы выпустить обновление, перешлите боту файлы со страницы выпуска (APK и EXE). Приложения клиентов сами предложат обновиться, а бот будет раздавать новые файлы.", 16, Ui.SOFT), 6);
        String an = adminNew;
        if (!an.isEmpty()) Ui.add(c, Ui.button(this, "Обновить админку до " + an, true, () -> updateSelf(an)), 12);

        c = Ui.card(box);
        c.addView(Ui.head(this, "Обслуживание"));
        Ui.row(c, "Обновить сервер", "Поставит версию из этого приложения. Клиенты и оплаты сохранятся", Ui.TEXT, () -> install(api.host.split(":")[0]));
        Ui.row(c, "Скопировать ссылку владельца", "Нужна для второго телефона. Даёт полный доступ", Ui.TEXT, () -> Ui.copy(this, getPreferences(0).getString("link", "")));
        Ui.row(c, "Отключить сервер от приложения", null, Ui.BAD, this::forget);
        JSONArray l = s.optJSONArray("log");
        if (l != null && l.length() > 0) {
            c = Ui.card(box);
            c.addView(Ui.head(this, "Последние события"));
            for (int i = l.length() - 1; i >= Math.max(0, l.length() - 12); i--) { JSONArray x = l.optJSONArray(i); Ui.add(c, Ui.text(this, new java.text.SimpleDateFormat("dd.MM HH:mm", java.util.Locale.ROOT).format(new java.util.Date(x.optLong(0) * 1000)) + "  " + x.optString(1), 14, Ui.SOFT), 8); }
        }
    }
}
