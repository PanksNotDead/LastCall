package app.lastcall.admin;

import android.content.Context;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.view.View;
import org.json.JSONArray;

/** Рисует QR-код, который посчитал сервер. */
final class Qr extends View {
    private final JSONArray rows;
    private final Paint p = new Paint();
    Qr(Context c, JSONArray rows) { super(c); this.rows = rows; setContentDescription("QR-код подключения"); }
    @Override protected void onMeasure(int w, int h) { int s = MeasureSpec.getSize(w); setMeasuredDimension(s, s); }
    @Override protected void onDraw(Canvas c) {
        c.drawColor(0xFFFFFFFF);
        int n = rows.length() + 8;
        float k = getWidth() / (float) n;
        p.setColor(0xFF000000);
        for (int y = 0; y < rows.length(); y++) { String r = rows.optString(y); for (int x = 0; x < r.length(); x++) if (r.charAt(x) == '1') c.drawRect((float) Math.floor((x + 4) * k), (float) Math.floor((y + 4) * k), (float) Math.ceil((x + 5) * k), (float) Math.ceil((y + 5) * k), p); }
    }
}
