package com.bareapk.tests;

import android.app.Activity;
import android.app.Instrumentation;
import android.app.UiAutomation;
import android.content.Intent;
import android.graphics.Bitmap;
import android.os.Bundle;
import android.util.Log;
import android.view.View;
import android.view.accessibility.AccessibilityNodeInfo;
import android.widget.Button;
import android.widget.EditText;
import android.widget.TextView;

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

        UiAutomation automation = getUiAutomation();
        AccessibilityNodeInfo root = automation.getRootInActiveWindow();
        Log.i("Tests", "root of " + root.getPackageName());
        AccessibilityNodeInfo node = root.findAccessibilityNodeInfosByText("Press").get(0);
        Log.i("Tests", "node " + node.getClassName() + " " + node.getViewIdResourceName() + " "
                + Tool.boundsOf(node).equals(Tool.boundsOf(button)));
        node.performAction(AccessibilityNodeInfo.ACTION_CLICK);
        waitForIdleSync();
        Log.i("Tests", "node " + text(button));

        Bitmap picture = automation.takeScreenshot();
        View screen = activity.getWindow().getDecorView();
        Log.i("Tests", "picture " + (picture.getWidth() == screen.getWidth()));
        Log.i("Tests", "command " + Tool.run(automation, "echo  one two"));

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

    private String text(TextView view) {
        String[] out = new String[1];
        runOnMainSync(() -> out[0] = view.getText().toString());
        return out[0];
    }
}
