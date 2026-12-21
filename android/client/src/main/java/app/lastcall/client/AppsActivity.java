package app.lastcall.client;

import android.app.Activity;
import android.content.Intent;
import android.content.pm.ApplicationInfo;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.os.Bundle;
import android.view.View;
import android.view.ViewGroup;
import android.widget.BaseAdapter;
import android.widget.CheckedTextView;
import android.widget.LinearLayout;
import android.widget.ListView;
import app.lastcall.ui.Ui;
import java.util.ArrayList;
import java.util.List;
import java.util.Set;
import java.util.TreeMap;

/** Какие приложения идут через туннель. */
public final class AppsActivity extends Activity {
    private Prefs prefs;
    private Set<String> chosen;
    private final List<String[]> apps = new ArrayList<>();

    @Override protected void onCreate(Bundle b) {
        super.onCreate(b);
        prefs = new Prefs(this);
        chosen = prefs.apps();
        LinearLayout box = Ui.screen(this);
        // Список длинный, поэтому прокручивается сам, без внешней прокрутки.
        ViewGroup outer = (ViewGroup) box.getParent();
        outer.removeView(box);
        box.setBackgroundColor(Ui.BG);
        box.setOnApplyWindowInsetsListener((v, i) -> { int p = Ui.dp(this, 20); v.setPadding(p + i.getSystemWindowInsetLeft(), p + i.getSystemWindowInsetTop(), p + i.getSystemWindowInsetRight(), i.getSystemWindowInsetBottom()); return i; });
        setContentView(box);
        box.addView(Ui.title(this, "Приложения"));
        String[] t = {"Все приложения", "Только выбранные", "Все, кроме выбранных"};
        ListView list = new ListView(this);
        LinearLayout pick = Ui.card(box);
        LinearLayout[] row = new LinearLayout[1];
        Runnable[] show = new Runnable[1];
        show[0] = () -> { if (row[0] != null) pick.removeView(row[0]); row[0] = Ui.row(pick, t[prefs.filter()], "Нажмите, чтобы изменить", Ui.TEXT, () -> Ui.dialog(this, "Через LastCall идут").setSingleChoiceItems(t, prefs.filter(), (d, w) -> { prefs.filter(w); d.dismiss(); show[0].run(); }).show()); list.setVisibility(prefs.filter() == 0 ? View.GONE : View.VISIBLE); };
        show[0].run();
        PackageManager m = getPackageManager();
        TreeMap<String, String> sorted = new TreeMap<>(String.CASE_INSENSITIVE_ORDER);
        for (ResolveInfo r : m.queryIntentActivities(new Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER), 0)) {
            ApplicationInfo a = r.activityInfo.applicationInfo;
            if (!a.packageName.equals(getPackageName())) sorted.put(a.loadLabel(m) + "\u0000" + a.packageName, a.packageName);
        }
        sorted.forEach((k, v) -> apps.add(new String[]{k.split("\u0000")[0], v}));
        list.setDivider(null);
        list.setAdapter(new BaseAdapter() {
            @Override public int getCount() { return apps.size(); }
            @Override public Object getItem(int i) { return apps.get(i); }
            @Override public long getItemId(int i) { return i; }
            @Override public View getView(int i, View v, ViewGroup p) {
                CheckedTextView c = v instanceof CheckedTextView ? (CheckedTextView) v : (CheckedTextView) getLayoutInflater().inflate(android.R.layout.simple_list_item_multiple_choice, p, false);
                c.setText(apps.get(i)[0]);
                c.setTextColor(Ui.TEXT);
                c.setTextSize(16);
                c.setCheckMarkTintList(android.content.res.ColorStateList.valueOf(Ui.ACCENT));
                c.setChecked(chosen.contains(apps.get(i)[1]));
                return c;
            }
        });
        list.setOnItemClickListener((p, v, i, id) -> { String a = apps.get(i)[1]; if (!chosen.remove(a)) chosen.add(a); prefs.apps(chosen); ((CheckedTextView) v).setChecked(chosen.contains(a)); });
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(-1, 0, 1);
        lp.topMargin = Ui.dp(this, 12);
        box.addView(list, lp);
        if (Tunnel.state.phase != Tunnel.OFF) Ui.toast(this, "Изменения сработают после повторного подключения");
    }
}
