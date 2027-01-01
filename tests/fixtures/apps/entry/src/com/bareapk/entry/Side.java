package com.bareapk.entry;

import android.service.quicksettings.Tile;
import android.service.quicksettings.TileService;
import android.util.Log;

/** A tile that a thread of its own changes, as apps do after work in the background. */
public final class Side extends TileService {
    @Override
    public void onStartListening() {
        super.onStartListening();
        new Thread(() -> {
            try {
                for (int i = 0; i < 20; i++) {
                    Tile tile = getQsTile();
                    tile.setState(i % 2 == 0 ? Tile.STATE_ACTIVE : Tile.STATE_INACTIVE);
                    tile.updateTile();
                    Thread.sleep(5);
                }
                Log.i("Entry", "tile changed");
            } catch (Throwable t) {
                Log.i("Entry", "tile failed " + t);
            }
        }).start();
    }
}
