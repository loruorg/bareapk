package com.bareapk.shortcuts;

import android.app.Activity;
import android.content.ComponentName;
import android.content.Intent;
import android.content.pm.ShortcutInfo;
import android.content.pm.ShortcutManager;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.graphics.drawable.Icon;
import android.os.Bundle;
import android.util.Log;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;

/** Offers shortcuts, changes them and does what a phone does not allow. */
public class Shortcuts extends Activity {
    private ShortcutManager manager;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        manager = getSystemService(ShortcutManager.class);
        String action = getIntent().getAction();
        log("opened with " + action.substring(action.lastIndexOf('.') + 1));
        if (!Intent.ACTION_MAIN.equals(action)) return;
        show("kept");
        if (!manager.getDynamicShortcuts().isEmpty()) return;
        for (ShortcutInfo info : manager.getManifestShortcuts()) {
            log("manifest " + info.getId() + " " + info.getShortLabel() + ", " + info.getLongLabel() + " " + info.getIntents().length
                    + " " + info.getCategories() + " " + info.isImmutable() + " " + info.getIcon());
        }
        log("set " + manager.setDynamicShortcuts(Arrays.asList(build("one", 1).build(), build("two", 0).build(), build("three", -1).build())));
        show("set");
        manager.addDynamicShortcuts(Collections.singletonList(build("four", 0).build()));
        show("added");
        manager.updateShortcuts(Arrays.asList(
                new ShortcutInfo.Builder(this, "three").setShortLabel("Third").setRank(0).build(),
                new ShortcutInfo.Builder(this, "none").setShortLabel("None").build()));
        show("updated");
        manager.pushDynamicShortcut(build("five", -1).build());
        show("pushed");
        manager.disableShortcuts(Collections.singletonList("four"));
        manager.removeDynamicShortcuts(Collections.singletonList("one"));
        show("removed");
        fails("manifest", () -> manager.removeDynamicShortcuts(Collections.singletonList("note")));
        fails("activity", () -> manager.addDynamicShortcuts(Collections.singletonList(
                build("six", 0).setActivity(new ComponentName(this, Note.class)).build())));
        fails("label", () -> manager.addDynamicShortcuts(Collections.singletonList(
                new ShortcutInfo.Builder(this, "six").setIntent(new Intent("open")).build())));
        List<ShortcutInfo> many = new ArrayList<>();
        for (int i = 0; i < manager.getMaxShortcutCountPerActivity(); i++) many.add(build("many" + i, i).build());
        fails("many", () -> manager.setDynamicShortcuts(many));
        many.subList(14, many.size()).clear();
        manager.setDynamicShortcuts(many);
        manager.pushDynamicShortcut(build("last", 0).build());
        List<ShortcutInfo> now = sorted();
        log("full " + now.size() + " " + now.get(0).getId() + " " + now.get(13).getId());
        manager.removeAllDynamicShortcuts();
        Bitmap red = Bitmap.createBitmap(48, 48, Bitmap.Config.ARGB_8888);
        red.eraseColor(Color.RED);
        manager.setDynamicShortcuts(Collections.singletonList(build("chat", 0).setIcon(Icon.createWithBitmap(red)).build()));
        show("done");
    }

    private ShortcutInfo.Builder build(String id, int rank) {
        Intent intent = new Intent(Intent.ACTION_EDIT).setClass(this, Note.class).putExtra("color", id);
        ShortcutInfo.Builder builder = new ShortcutInfo.Builder(this, id).setShortLabel("The " + id).setIntent(intent);
        return rank < 0 ? builder : builder.setRank(rank);
    }

    private List<ShortcutInfo> sorted() {
        List<ShortcutInfo> all = new ArrayList<>(manager.getDynamicShortcuts());
        all.sort((a, b) -> a.getRank() - b.getRank());
        return all;
    }

    private void show(String when) {
        StringBuilder text = new StringBuilder(when);
        for (ShortcutInfo info : sorted()) text.append(' ').append(info.getRank()).append(' ').append(info.getShortLabel());
        log(text.toString());
    }

    private static void fails(String what, Runnable call) {
        try {
            call.run();
            log(what + " is no fault");
        } catch (RuntimeException e) {
            log(what + ": " + e.getClass().getSimpleName() + " " + e.getMessage());
        }
    }

    private static void log(String text) {
        Log.i("Shortcuts", text);
    }
}
