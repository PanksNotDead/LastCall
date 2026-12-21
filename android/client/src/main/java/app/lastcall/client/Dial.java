package app.lastcall.client;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.Typeface;
import android.view.View;
import app.lastcall.ui.Ui;

/** Главная кнопка: диск из 48 делений. При подключении по нему бежит гудок, на связи он горит целиком. */
final class Dial extends View {
    private static final int TICKS = 48;
    private final Paint tick = new Paint(Paint.ANTI_ALIAS_FLAG), fill = new Paint(Paint.ANTI_ALIAS_FLAG), text = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final boolean still;
    private int phase = -1;
    private float lit;

    Dial(Context c) {
        super(c);
        tick.setStrokeCap(Paint.Cap.ROUND);
        text.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        text.setTextAlign(Paint.Align.CENTER);
        still = android.provider.Settings.Global.getFloat(c.getContentResolver(), android.provider.Settings.Global.ANIMATOR_DURATION_SCALE, 1) == 0;
        setClickable(true);
        setFocusable(true);
    }
    void phase(int p) {
        if (p == phase) return;
        phase = p;
        setContentDescription(label());
        invalidate();
    }
    private String label() { return phase == Tunnel.ON ? "Отключить" : phase == Tunnel.BUSY ? "Отмена" : "Подключить"; }
    @Override public CharSequence getAccessibilityClassName() { return "android.widget.Button"; }
    @Override protected void onMeasure(int w, int h) { int s = Math.min(MeasureSpec.getSize(w), Ui.dp(getContext(), 250)); setMeasuredDimension(MeasureSpec.getSize(w), s); }
    @Override protected void drawableStateChanged() { super.drawableStateChanged(); invalidate(); }

    @Override protected void onDraw(Canvas c) {
        float x = getWidth() / 2f, y = getHeight() / 2f, r = y - Ui.dp(getContext(), 8);
        boolean on = phase == Tunnel.ON, busy = phase == Tunnel.BUSY;
        lit += ((on ? 1f : 0f) - lit) * (still ? 1f : 0.12f);
        fill.setColor(isPressed() || isFocused() ? 0xFF241A42 : Ui.CARD);
        c.drawCircle(x, y, r * 0.76f, fill);
        float head = still ? 0 : (System.nanoTime() / 1_600_000_000f) % 1f * TICKS;
        tick.setStrokeWidth(Ui.dp(getContext(), 3.4f));
        for (int i = 0; i < TICKS; i++) {
            double a = Math.PI * 2 * i / TICKS - Math.PI / 2;
            float k = lit;
            if (busy) { float d = (head - i + TICKS) % TICKS; k = still ? (i % 4 == 0 ? 1f : 0.15f) : Math.max(0, 1 - d / 16f); }
            tick.setColor(mix(0xFF3A2D5C, on ? Ui.GOOD : Ui.ACCENT, k));
            float in = r * (0.87f - 0.02f * k), out = r * 0.97f;
            c.drawLine(x + (float) Math.cos(a) * in, y + (float) Math.sin(a) * in, x + (float) Math.cos(a) * out, y + (float) Math.sin(a) * out, tick);
        }
        text.setColor(Ui.TEXT);
        text.setTextSize(Ui.dp(getContext(), 21));
        c.drawText(label(), x, y - (text.ascent() + text.descent()) / 2, text);
        if (!still && (busy || Math.abs((on ? 1f : 0f) - lit) > 0.01f)) postInvalidateOnAnimation();
    }
    private static int mix(int a, int b, float k) {
        int o = 0xFF000000;
        for (int s = 0; s <= 16; s += 8) { int p = a >> s & 255, q = b >> s & 255; o |= Math.round(p + (q - p) * k) << s; }
        return o;
    }
}
