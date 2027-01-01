package com.bareapk.tests;

import android.accessibilityservice.AccessibilityServiceInfo;
import android.app.Activity;
import android.app.Instrumentation;
import android.app.UiAutomation;
import android.content.Intent;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.os.Bundle;
import android.os.SystemClock;
import android.util.Log;
import android.view.KeyEvent;
import android.view.View;
import android.view.WindowManager;
import android.view.accessibility.AccessibilityManager;
import android.view.accessibility.AccessibilityNodeInfo;
import android.widget.Button;
import android.widget.EditText;
import android.widget.TextView;
import java.io.IOException;
import java.util.zip.ZipFile;

/** Tests in the process of the app: they open its activity, touch it and write into it. */
public class Runner extends Instrumentation {
    private Bundle arguments;

    @Override
    public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        this.arguments = arguments;
        start();
    }

    @Override
    public void onStart() {
        super.onStart();
        Log.i("Tests", "argument " + arguments.getString("size"));
        Log.i("Tests", getContext().getPackageName() + " tests " + getTargetContext().getPackageName());
        Log.i("Tests", "resources " + getContext().getString(R.string.app_name));
        for (String file : getTargetContext().getApplicationInfo().sharedLibraryFiles) {
            try (ZipFile library = new ZipFile(file)) {
                Log.i("Tests", "library " + library.getName());
            } catch (IOException e) {
                Log.e("Tests", file, e);
            }
        }
        Bitmap dark = getUiAutomation().takeScreenshot();
        Log.i("Tests", "picture of nothing " + (dark != null && dark.getPixel(1, 1) == Color.BLACK));
        Intent intent = getTargetContext().getPackageManager()
                .getLaunchIntentForPackage(getTargetContext().getPackageName());
        Activity activity = startActivitySync(intent.putExtra("by", "tests"));
        Button button = activity.findViewById(android.R.id.button1);
        EditText field = activity.findViewById(android.R.id.edit);
        waitForIdleSync();

        Tool.tap(this, button);
        Log.i("Tests", "button " + text(button));
        runOnMainSync(() -> button.setText("Press"));

        runOnMainSync(field::requestFocus);
        sendStringSync("abc");
        waitForIdleSync();
        Log.i("Tests", "field " + text(field));
        // Keys end the touch mode, and only then a list has a selection.
        boolean afterKeys = field.isInTouchMode();
        setInTouchMode(true);
        waitForIdleSync();
        Log.i("Tests", "touch mode " + afterKeys + " then " + field.isInTouchMode());

        UiAutomation automation = getUiAutomation();
        AccessibilityNodeInfo root = automation.getRootInActiveWindow();
        Log.i("Tests", "root of " + root.getPackageName());
        AccessibilityManager manager = getTargetContext().getSystemService(AccessibilityManager.class);
        Log.i("Tests", "accessibility " + manager.isEnabled() + " services " + manager.getEnabledAccessibilityServiceList(
                AccessibilityServiceInfo.FEEDBACK_ALL_MASK));
        AccessibilityNodeInfo node = root.findAccessibilityNodeInfosByText("Press").get(0);
        Log.i("Tests", "node " + node.getClassName() + " " + node.getViewIdResourceName() + " "
                + Tool.boundsOf(node).equals(Tool.boundsOf(button)));
        node.performAction(AccessibilityNodeInfo.ACTION_CLICK);
        waitForIdleSync();
        Log.i("Tests", "node " + text(button));

        Bitmap picture = automation.takeScreenshot();
        View screen = activity.getWindow().getDecorView();
        Log.i("Tests", "picture " + (picture.getWidth() == screen.getWidth()));
        runOnMainSync(() -> screen.setBackgroundColor(Color.GREEN));
        Log.i("Tests", "picture of a page " + shows(Color.GREEN));
        runOnMainSync(() -> activity.getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE));
        Log.i("Tests", "picture of a protected page " + shows(Color.BLACK));
        runOnMainSync(() -> activity.getWindow().clearFlags(WindowManager.LayoutParams.FLAG_SECURE));
        Log.i("Tests", "picture of an open page " + shows(Color.GREEN));
        Log.i("Tests", "command " + Tool.run(automation, "echo  one two"));
        sendKeyDownUpSync(KeyEvent.KEYCODE_HOME);
        waitForIdleSync();
        Log.i("Tests", "focus after home " + activity.hasWindowFocus());
        runOnMainSync(activity::finish);
        Activity last = startActivitySync(intent);
        runOnMainSync(last::finish);
        boolean isGone = false;
        for (int i = 0; i < 100 && !isGone; i++) {
            SystemClock.sleep(10);
            isGone = last.isDestroyed();
        }
        Log.i("Tests", "the last activity is gone " + isGone);

        Bundle step = new Bundle();
        step.putString("test", "press");
        step.putInt("current", 1);
        sendStatus(0, step);
        Bundle more = new Bundle();
        more.putString("added", "before");
        addResults(more);
        Bundle results = new Bundle();
        results.putString("stream", "all done");
        finish(Activity.RESULT_OK, results);
    }

    /** If the middle of the screen has this color in a moment. */
    private boolean shows(int color) {
        int found = 0;
        for (int i = 0; i < 100; i++) {
            Bitmap picture = getUiAutomation().takeScreenshot();
            found = picture.getPixel(picture.getWidth() / 2, picture.getHeight() / 2);
            if (found == color) {
                return true;
            }
            SystemClock.sleep(20);
        }
        Log.i("Tests", "color " + Integer.toHexString(found));
        return false;
    }

    private String text(TextView view) {
        String[] out = new String[1];
        runOnMainSync(() -> out[0] = view.getText().toString());
        return out[0];
    }
}
