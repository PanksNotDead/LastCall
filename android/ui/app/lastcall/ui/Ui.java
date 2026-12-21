package app.lastcall.ui;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.res.ColorStateList;
import android.graphics.Color;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.RippleDrawable;
import android.text.InputType;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.Switch;
import android.widget.TextView;
import android.widget.Toast;
import java.util.function.Consumer;

/** Один вид для обоих приложений: цвета, карточки, кнопки, строки. */
public final class Ui {
    public static final int BG = 0xFF07040F, CARD = 0xFF120C22, LINE = 0xFF2B2145, TEXT = 0xFFF1EDF9, SOFT = 0xFFB5AACB, ACCENT = 0xFFC88BFF, DEEP = 0xFF5524F5, GOOD = 0xFF55D6A0, WARN = 0xFFFFB75E, BAD = 0xFFFF9C93;
    private Ui() {}

    public static int dp(Context c, float v) { return Math.round(v * c.getResources().getDisplayMetrics().density); }

    /** Экран с прокруткой; отступы учитывают системные панели и клавиатуру. */
    public static LinearLayout screen(Activity a) {
        LinearLayout box = new LinearLayout(a);
        box.setOrientation(LinearLayout.VERTICAL);
        int p = dp(a, 20);
        box.setPadding(p, p, p, p);
        ScrollView s = new ScrollView(a);
        s.setFillViewport(true);
        s.setBackgroundColor(BG);
        s.addView(box, new ViewGroup.LayoutParams(-1, -2));
        s.setOnApplyWindowInsetsListener((v, i) -> {
            if (android.os.Build.VERSION.SDK_INT >= 30) {
                android.graphics.Insets b = i.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.ime() | WindowInsets.Type.displayCutout());
                v.setPadding(b.left, b.top, b.right, b.bottom);
            } else {
                v.setPadding(i.getSystemWindowInsetLeft(), i.getSystemWindowInsetTop(), i.getSystemWindowInsetRight(), i.getSystemWindowInsetBottom());
            }
            return i;
        });
        a.setContentView(s);
        return box;
    }

    public static TextView text(Context c, CharSequence t, float sp, int color) {
        TextView v = new TextView(c);
        v.setText(t);
        v.setTextSize(sp);
        v.setTextColor(color);
        v.setLineSpacing(0, 1.15f);
        return v;
    }
    public static TextView title(Context c, CharSequence t) { TextView v = text(c, t, 24, TEXT); v.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL)); return v; }
    public static TextView head(Context c, CharSequence t) { TextView v = text(c, t, 17, TEXT); v.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL)); return v; }

    static Drawable shape(Context c, int fill, int stroke, float r) {
        GradientDrawable d = new GradientDrawable();
        d.setColor(fill);
        d.setCornerRadius(dp(c, r));
        if (stroke != 0) d.setStroke(dp(c, 1), stroke);
        return d;
    }
    static Drawable pressable(Context c, int fill, int stroke, float r) { return new RippleDrawable(ColorStateList.valueOf(0x33C88BFF), shape(c, fill, stroke, r), shape(c, Color.WHITE, 0, r)); }

    public static LinearLayout card(LinearLayout to) {
        Context c = to.getContext();
        LinearLayout l = new LinearLayout(c);
        l.setOrientation(LinearLayout.VERTICAL);
        int p = dp(c, 16);
        l.setPadding(p, p, p, p);
        l.setBackground(shape(c, CARD, LINE, 18));
        add(to, l, 12);
        return l;
    }
    public static <T extends View> T add(LinearLayout to, T v, float top) {
        LinearLayout.LayoutParams p = new LinearLayout.LayoutParams(-1, -2);
        p.topMargin = dp(to.getContext(), top);
        to.addView(v, p);
        return v;
    }

    /** Главная кнопка: main — залитая, иначе контурная. */
    public static TextView button(Context c, String t, boolean main, Runnable r) {
        TextView v = text(c, t, 16, main ? 0xFF24004A : TEXT);
        v.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        v.setGravity(Gravity.CENTER);
        v.setMinHeight(dp(c, 50));
        int p = dp(c, 14);
        v.setPadding(p, dp(c, 8), p, dp(c, 8));
        v.setBackground(main ? pressable(c, ACCENT, 0, 14) : pressable(c, 0x00000000, 0xFF5A4C7C, 14));
        v.setClickable(true);
        v.setFocusable(true);
        v.setAccessibilityDelegate(new View.AccessibilityDelegate() { @Override public void onInitializeAccessibilityNodeInfo(View h, android.view.accessibility.AccessibilityNodeInfo i) { super.onInitializeAccessibilityNodeInfo(h, i); i.setClassName("android.widget.Button"); } });
        v.setOnClickListener(x -> r.run());
        return v;
    }
    /** Две кнопки в ряд. */
    public static LinearLayout pair(Context c, View a, View b) {
        LinearLayout l = new LinearLayout(c);
        l.addView(a, new LinearLayout.LayoutParams(0, -2, 1));
        LinearLayout.LayoutParams p = new LinearLayout.LayoutParams(0, -2, 1);
        p.leftMargin = dp(c, 10);
        l.addView(b, p);
        return l;
    }
    /** Строка-ссылка: заголовок, пояснение, нажатие. */
    public static LinearLayout row(LinearLayout to, CharSequence t, CharSequence sub, int color, Runnable r) {
        Context c = to.getContext();
        LinearLayout l = new LinearLayout(c);
        l.setOrientation(LinearLayout.VERTICAL);
        l.setPadding(0, dp(c, 10), 0, dp(c, 10));
        l.addView(text(c, t, 16, color));
        if (sub != null && sub.length() > 0) l.addView(text(c, sub, 14, SOFT));
        if (r != null) {
            l.setMinimumHeight(dp(c, 48));
            l.setGravity(Gravity.CENTER_VERTICAL);
            l.setBackground(new RippleDrawable(ColorStateList.valueOf(0x22C88BFF), null, shape(c, Color.WHITE, 0, 10)));
            l.setOnClickListener(v -> r.run());
        }
        to.addView(l, new LinearLayout.LayoutParams(-1, -2));
        return l;
    }
    public static Switch toggle(LinearLayout to, String t, boolean on, Consumer<Boolean> f) {
        Context c = to.getContext();
        Switch s = new Switch(c);
        s.setText(t);
        s.setTextSize(16);
        s.setTextColor(TEXT);
        s.setMinHeight(dp(c, 48));
        s.setChecked(on);
        int[][] st = {{android.R.attr.state_checked}, {}};
        s.setThumbTintList(new ColorStateList(st, new int[]{ACCENT, SOFT}));
        s.setTrackTintList(new ColorStateList(st, new int[]{0x885524F5, 0x55B5AACB}));
        s.setOnCheckedChangeListener((b, v) -> f.accept(v));
        to.addView(s, new LinearLayout.LayoutParams(-1, -2));
        return s;
    }
    public static EditText field(LinearLayout to, String label, String value, boolean number) {
        Context c = to.getContext();
        TextView l = text(c, label, 14, SOFT);
        add(to, l, 12);
        EditText e = new EditText(c);
        e.setId(View.generateViewId());
        l.setLabelFor(e.getId());
        e.setText(value);
        e.setTextSize(16);
        e.setTextColor(TEXT);
        e.setHintTextColor(0xFF7A6D94);
        e.setSingleLine(true);
        e.setInputType(number ? InputType.TYPE_CLASS_NUMBER : InputType.TYPE_CLASS_TEXT);
        int p = dp(c, 12);
        e.setPadding(p, p, p, p);
        e.setBackground(shape(c, 0xFF1C1433, 0xFF5A4C7C, 12));
        add(to, e, 6);
        return e;
    }

    public static void toast(Context c, String t) { Toast.makeText(c, t, Toast.LENGTH_LONG).show(); }
    public static void copy(Context c, String t) {
        ClipData d = ClipData.newPlainText("LastCall", t);
        if (android.os.Build.VERSION.SDK_INT >= 33) { android.os.PersistableBundle b = new android.os.PersistableBundle(); b.putBoolean("android.content.extra.IS_SENSITIVE", true); d.getDescription().setExtras(b); }
        c.getSystemService(ClipboardManager.class).setPrimaryClip(d);
        toast(c, "Скопировано");
    }
    public static String clipboard(Context c) {
        ClipData d = c.getSystemService(ClipboardManager.class).getPrimaryClip();
        CharSequence t = d == null || d.getItemCount() == 0 ? null : d.getItemAt(0).coerceToText(c);
        return t == null ? "" : t.toString().trim();
    }
    public static AlertDialog.Builder dialog(Context c, String title) { return new AlertDialog.Builder(c, android.R.style.Theme_DeviceDefault_Dialog_Alert).setTitle(title); }
    public static void confirm(Context c, String title, String text, String yes, Runnable r) { dialog(c, title).setMessage(text).setPositiveButton(yes, (d, w) -> r.run()).setNegativeButton("Отмена", null).show(); }
    /** Содержимое диалога с полями. */
    public static LinearLayout form(Context c) { LinearLayout l = new LinearLayout(c); l.setOrientation(LinearLayout.VERTICAL); int p = dp(c, 22); l.setPadding(p, 0, p, p / 2); return l; }

    public static String size(long b) { return b < 1L << 20 ? (b >> 10) + " КБ" : b < 1L << 30 ? String.format("%.1f МБ", b / 1048576.0) : String.format("%.2f ГБ", b / 1073741824.0); }
    public static String date(long sec) { return new java.text.SimpleDateFormat("d MMMM yyyy", new java.util.Locale("ru")).format(new java.util.Date(sec * 1000)); }
    public static String plural(long n, String one, String few, String many) { long a = n % 10, b = n % 100; return n + " " + (b >= 11 && b <= 14 ? many : a == 1 ? one : a >= 2 && a <= 4 ? few : many); }
}
