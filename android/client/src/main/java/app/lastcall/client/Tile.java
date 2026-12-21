package app.lastcall.client;

import android.app.PendingIntent;
import android.content.Intent;
import android.net.VpnService;
import android.os.Build;
import android.service.quicksettings.TileService;

/** Кнопка в шторке. */
public final class Tile extends TileService {
    @Override public void onStartListening() {
        android.service.quicksettings.Tile t = getQsTile();
        if (t == null) return;
        boolean on = Tunnel.state.phase == Tunnel.ON || Tunnel.state.phase == Tunnel.BUSY;
        t.setState(on ? android.service.quicksettings.Tile.STATE_ACTIVE : android.service.quicksettings.Tile.STATE_INACTIVE);
        t.updateTile();
    }
    @SuppressWarnings("deprecation")
    @Override public void onClick() {
        if (Tunnel.state.phase == Tunnel.ON || Tunnel.state.phase == Tunnel.BUSY) { Tunnel.stop(this); return; }
        if (new Prefs(this).link().isEmpty() || VpnService.prepare(this) != null) {
            Intent i = new Intent(this, MainActivity.class).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            if (Build.VERSION.SDK_INT >= 34) startActivityAndCollapse(PendingIntent.getActivity(this, 2, i, PendingIntent.FLAG_IMMUTABLE)); else startActivityAndCollapse(i);
            return;
        }
        Tunnel.start(this);
    }
}
