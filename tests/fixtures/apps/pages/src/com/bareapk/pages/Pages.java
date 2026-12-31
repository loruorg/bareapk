package com.bareapk.pages;

import android.app.Activity;
import android.graphics.Rect;
import android.os.Bundle;
import android.view.View;
import android.view.accessibility.AccessibilityNodeInfo;
import android.view.accessibility.AccessibilityNodeProvider;
import android.widget.Button;
import android.widget.FrameLayout;

/** Two pages with the same button. The first one lies beside the screen, and its button says that it is there. */
public final class Pages extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        int width = getResources().getDisplayMetrics().widthPixels;
        FrameLayout both = new FrameLayout(this);
        both.addView(page("Beside", width));
        both.addView(page("Tapped", 0));
        Button clear = new Button(this);
        clear.setAllCaps(false);
        clear.setText("Clear");
        clear.setAlpha(0);
        both.addView(clear, new FrameLayout.LayoutParams(200, 100));
        setContentView(both);
    }

    private View page(String answer, int left) {
        Button button = new Button(this);
        button.setAllCaps(false);
        button.setText("Same");
        button.setOnClickListener(view -> button.setText(answer));
        button.setAccessibilityDelegate(new View.AccessibilityDelegate() {
            @Override
            public AccessibilityNodeProvider getAccessibilityNodeProvider(View host) {
                return new Whole(host);
            }
        });
        FrameLayout page = new FrameLayout(this);
        page.setTranslationX(left);
        FrameLayout.LayoutParams place = new FrameLayout.LayoutParams(300, 100);
        place.topMargin = 400;
        page.addView(button, place);
        return page;
    }

    /** Describes a view with all of its area, wherever that is. */
    private static final class Whole extends AccessibilityNodeProvider {
        private final View host;

        Whole(View host) {
            this.host = host;
        }

        @Override
        public AccessibilityNodeInfo createAccessibilityNodeInfo(int part) {
            AccessibilityNodeInfo info = AccessibilityNodeInfo.obtain(host);
            host.onInitializeAccessibilityNodeInfo(info);
            int[] place = new int[2];
            host.getLocationOnScreen(place);
            info.setBoundsInScreen(new Rect(place[0], place[1], place[0] + host.getWidth(), place[1] + host.getHeight()));
            return info;
        }
    }
}
