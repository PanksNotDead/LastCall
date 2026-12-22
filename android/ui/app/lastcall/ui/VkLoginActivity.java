package app.lastcall.ui;

import android.annotation.SuppressLint;
import android.app.Activity;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;
import android.view.ViewGroup;
import android.webkit.CookieManager;
import android.webkit.JavascriptInterface;
import android.webkit.WebResourceRequest;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.LinearLayout;
import android.widget.TextView;
import org.json.JSONObject;

/**
 * Вход в аккаунт VK на странице самого VK. Пароль вводится на сайте VK, приложение его не видит.
 * После входа страница звонков выдаёт веб-токен — его и возвращаем: token, uid, expires.
 */
public final class VkLoginActivity extends Activity {
    private static final String LOGIN = "https://calls.vk.ru/call.php?act=standalone_login";
    private static final String SCRIPT = "(async()=>{try{"
        + "for(let i=0;i<120&&(typeof window.vkApi?.login!=='function'||!(Number(window.vk?.id)>0));i++)await new Promise(r=>setTimeout(r,250));"
        + "if(typeof window.vkApi?.login!=='function'||!(Number(window.vk?.id)>0)){LastCallBridge.done(JSON.stringify({login:1}));return;}"
        + "const r=await window.vkApi.login('web_token',{},{},false);"
        + "LastCallBridge.done(JSON.stringify({token:r&&r.access_token||'',uid:String(window.vk.id),expires:Number(r&&r.expires)||0}));"
        + "}catch(e){LastCallBridge.done(JSON.stringify({error:String(e)}))}})();";
    private WebView web;
    private TextView hint;
    private boolean asked, done;

    /** Выйти: забыть вход на сайте VK. */
    public static void logout() { CookieManager.getInstance().removeAllCookies(null); CookieManager.getInstance().flush(); }

    @SuppressLint({"SetJavaScriptEnabled", "AddJavascriptInterface"})
    @Override protected void onCreate(Bundle b) {
        super.onCreate(b);
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setBackgroundColor(Ui.BG);
        box.setFitsSystemWindows(true);
        hint = Ui.text(this, "Войдите в свой аккаунт VK. Пароль вводится на сайте VK, приложение его не видит.", 14, Ui.SOFT);
        int p = Ui.dp(this, 14);
        hint.setPadding(p, p, p, p);
        box.addView(hint);
        web = new WebView(this);
        web.getSettings().setJavaScriptEnabled(true);
        web.getSettings().setDomStorageEnabled(true);
        web.getSettings().setAllowFileAccess(false);
        web.getSettings().setAllowContentAccess(false);
        CookieManager.getInstance().setAcceptCookie(true);
        web.addJavascriptInterface(new Bridge(), "LastCallBridge");
        web.setWebViewClient(new WebViewClient() {
            @Override public boolean shouldOverrideUrlLoading(WebView v, WebResourceRequest r) { return !allowed(r.getUrl()); }
            @Override public void onPageFinished(WebView v, String url) {
                Uri u = Uri.parse(url);
                String path = u.getPath() == null ? "/" : u.getPath();
                if ("calls.vk.ru".equals(u.getHost()) && (path.equals("/") || path.equals("/index.php") || path.isEmpty())) { hint.setText("Получаю доступ к звонкам"); v.evaluateJavascript(SCRIPT, null); }
            }
        });
        box.addView(web, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1));
        setContentView(box);
        web.loadUrl("https://calls.vk.ru/");
    }
    /** Только сайты VK: вход, проверка, звонки. Остальные ссылки не открываем. */
    private static boolean allowed(Uri u) {
        String h = u.getHost() == null ? "" : u.getHost().toLowerCase(java.util.Locale.ROOT);
        if (!"https".equals(u.getScheme())) return false;
        for (String d : new String[]{"vk.ru", "vk.com", "vk.me", "vkuser.net", "userapi.com", "mail.ru", "ok.ru", "okcdn.ru", "mycdn.me"}) if (h.equals(d) || h.endsWith("." + d)) return true;
        return false;
    }
    private final class Bridge {
        @JavascriptInterface public void done(String json) {
            runOnUiThread(() -> {
                if (done || isFinishing()) return;
                try {
                    JSONObject j = new JSONObject(json);
                    if (j.has("login")) {
                        if (asked) return;
                        asked = true;
                        hint.setText("Войдите в свой аккаунт VK. Пароль вводится на сайте VK, приложение его не видит.");
                        web.loadUrl(LOGIN);
                        return;
                    }
                    String t = j.optString("token");
                    if (t.isEmpty()) { hint.setText("VK не выдал доступ: " + j.optString("error", "попробуйте ещё раз")); return; }
                    done = true;
                    setResult(RESULT_OK, new Intent().putExtra("token", t).putExtra("uid", Long.parseLong(j.getString("uid"))).putExtra("expires", j.optLong("expires")));
                    finish();
                } catch (Exception e) { hint.setText("Не удалось прочитать ответ VK"); }
            });
        }
    }
    @Override protected void onDestroy() { if (web != null) { web.removeJavascriptInterface("LastCallBridge"); web.destroy(); } super.onDestroy(); }
}
