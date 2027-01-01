package com.bareapk.painted;

import android.accessibilityservice.AccessibilityServiceInfo;
import android.app.Activity;
import android.content.ComponentName;
import android.content.Context;
import android.graphics.Rect;
import android.os.Bundle;
import android.provider.Settings;
import android.util.Log;
import android.view.MotionEvent;
import android.view.SurfaceView;
import android.view.accessibility.AccessibilityManager;
import android.view.accessibility.AccessibilityNodeInfo;
import android.view.accessibility.AccessibilityNodeProvider;
import android.widget.FrameLayout;
import java.util.ArrayList;
import java.util.List;

/** Paints its button on a surface, and describes it only while somebody reads the screen, as toolkits with own widgets do. */
public class Painted extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        setContentView(new Board(this));
    }

    private static final class Board extends FrameLayout {
        private static final int BUTTON = 1;
        private final Rect place = new Rect(100, 200, 400, 300);
        private AccessibilityNodeProvider nodes;
        private int taps;

        Board(Context context) {
            super(context);
            addView(new SurfaceView(context));
            AccessibilityManager manager = context.getSystemService(AccessibilityManager.class);
            manager.addAccessibilityStateChangeListener(isOn -> postDelayed(() -> {
                nodes = isOn && hasReader(manager) ? new Nodes() : null;
                Log.i("Painted", nodes != null ? "somebody reads" : "nobody reads");
            }, 50));
        }

        /** Browser engines want a service in the list, take its name, and trust the list only if the setting says the same. */
        private boolean hasReader(AccessibilityManager manager) {
            List<String> names = new ArrayList<>();
            for (AccessibilityServiceInfo service : manager.getEnabledAccessibilityServiceList(
                    AccessibilityServiceInfo.FEEDBACK_ALL_MASK)) {
                names.add(ComponentName.unflattenFromString(service.getId()).flattenToShortString());
            }
            String setting = Settings.Secure.getString(
                    getContext().getContentResolver(), Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES);
            return !names.isEmpty() && String.join(":", names).equals(setting);
        }

        @Override
        public AccessibilityNodeProvider getAccessibilityNodeProvider() {
            return nodes;
        }

        @Override
        public boolean onTouchEvent(MotionEvent event) {
            if (event.getAction() == MotionEvent.ACTION_UP && place.contains((int) event.getX(), (int) event.getY())) {
                taps++;
            }
            return true;
        }

        private final class Nodes extends AccessibilityNodeProvider {
            @Override
            public AccessibilityNodeInfo createAccessibilityNodeInfo(int id) {
                if (id == HOST_VIEW_ID) {
                    AccessibilityNodeInfo info = AccessibilityNodeInfo.obtain(Board.this);
                    onInitializeAccessibilityNodeInfo(info);
                    info.addChild(Board.this, BUTTON);
                    return info;
                }
                AccessibilityNodeInfo info = AccessibilityNodeInfo.obtain(Board.this, id);
                int[] corner = new int[2];
                getLocationOnScreen(corner);
                Rect bounds = new Rect(place);
                bounds.offset(corner[0], corner[1]);
                info.setBoundsInScreen(bounds);
                info.setParent(Board.this);
                info.setClassName("android.widget.Button");
                info.setContentDescription("Count " + taps);
                info.setClickable(true);
                info.setEnabled(true);
                info.setVisibleToUser(true);
                return info;
            }
        }
    }
}
