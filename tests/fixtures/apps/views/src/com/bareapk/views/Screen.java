package com.bareapk.views;

import android.app.Activity;
import android.app.AlertDialog;
import android.graphics.PixelFormat;
import android.os.Bundle;
import android.text.Editable;
import android.text.Layout;
import android.text.TextWatcher;
import android.util.Log;
import android.view.View;
import android.view.WindowManager;
import android.widget.AbsListView;
import android.widget.ArrayAdapter;
import android.widget.CheckBox;
import android.widget.EditText;
import android.widget.ListView;
import android.widget.TextView;
import android.widget.Toast;

/** One view of each common kind. */
public final class Screen extends Activity implements TextWatcher, AbsListView.OnScrollListener {
    private boolean ready;
    private int scrolling;

    private static void say(String text) {
        Log.i("Views", text);
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        setContentView(R.layout.screen);
        TextView title = findViewById(R.id.title);
        title.setText(getString(R.string.title, "Android"));
        EditText edit = findViewById(R.id.edit);
        edit.addTextChangedListener(this);
        edit.setTag(Busy.all(1));
        findViewById(R.id.press).setOnClickListener(view -> {
            say("pressed with " + edit.getText());
            Toast toast = Toast.makeText(this, "Pressed", Toast.LENGTH_SHORT);
            toast.addCallback(new Toast.Callback() {
                @Override
                public void onToastShown() {
                    say("toast shown");
                }
            });
            toast.show();
            // The same one again changes nothing.
            toast.show();
        });
        CheckBox check = findViewById(R.id.check);
        check.setOnCheckedChangeListener((view, on) -> {
            say("checked " + on);
            new AlertDialog.Builder(this).setTitle("Question").setMessage("Is it on?")
                    .setPositiveButton("Yes", (dialog, which) -> say("dialog " + which))
                    .setOnDismissListener(dialog -> say("dialog gone")).show();
        });
        ListView list = findViewById(R.id.list);
        String[] rows = new String[100];
        for (int i = 0; i < rows.length; i++) {
            rows[i] = "Row " + i;
        }
        list.setAdapter(new ArrayAdapter<>(this, android.R.layout.simple_list_item_1, rows));
        list.setOnItemClickListener((parent, view, position, id) -> {
            say("row " + position);
            flash(10);
        });
        list.setOnScrollListener(this);
        title.getViewTreeObserver().addOnGlobalLayoutListener(this::whenLaidOut);
    }

    /** Windows that end while their first picture is on its way to the screen. */
    private void flash(int times) {
        if (times == 0) {
            say("windows gone");
            return;
        }
        View view = new View(this);
        view.getViewTreeObserver().addOnDrawListener(() -> view.getHandler().postAtFrontOfQueue(() -> {
            if (view.isAttachedToWindow()) {
                getWindowManager().removeViewImmediate(view);
                findViewById(R.id.list).postDelayed(() -> flash(times - 1), 30);
            }
        }));
        WindowManager.LayoutParams place = new WindowManager.LayoutParams(200, 200,
                WindowManager.LayoutParams.TYPE_APPLICATION_PANEL, WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE,
                PixelFormat.TRANSLUCENT);
        getWindowManager().addView(view, place);
    }

    private void whenLaidOut() {
        if (ready) {
            return;
        }
        ready = true;
        for (int id : new int[] {R.id.title, R.id.paragraph, R.id.edit, R.id.press, R.id.check, R.id.list}) {
            View view = findViewById(id);
            int[] place = new int[2];
            view.getLocationOnScreen(place);
            say(getResources().getResourceEntryName(id) + " " + place[0] + "," + place[1] + " " + view.getWidth()
                    + "x" + view.getHeight());
        }
        TextView paragraph = findViewById(R.id.paragraph);
        Layout layout = paragraph.getLayout();
        StringBuilder lines = new StringBuilder();
        for (int i = 0; i < layout.getLineCount(); i++) {
            lines.append('|').append(paragraph.getText(), layout.getLineStart(i), layout.getLineEnd(i));
        }
        say("paragraph " + layout.getLineCount() + " lines of " + layout.getLineBottom(0) + lines);
        getWindow().getDecorView().post(() -> say("ready"));
    }

    @Override
    public void beforeTextChanged(CharSequence text, int start, int count, int after) {
    }

    @Override
    public void onTextChanged(CharSequence text, int start, int before, int count) {
        say("text " + text + " at " + start + " " + before + " " + count);
    }

    @Override
    public void afterTextChanged(Editable text) {
    }

    @Override
    public void onScrollStateChanged(AbsListView view, int state) {
        if (state != scrolling) {
            scrolling = state;
            say("scroll state " + state + (state == 0 ? " moved " + (view.getFirstVisiblePosition() > 0) : ""));
        }
    }

    @Override
    public void onScroll(AbsListView view, int first, int visible, int all) {
    }
}
