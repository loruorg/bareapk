package com.bareapk.host;

import android.app.Activity;
import android.os.Bundle;
import android.text.Editable;
import android.text.InputType;
import android.text.TextWatcher;
import android.util.Log;
import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.View;
import android.view.inputmethod.EditorInfo;
import android.widget.EditText;
import android.widget.LinearLayout;

/** Says what arrives from the keyboard, the mouse and the window of the host. */
public final class Host extends Activity implements TextWatcher {
    private boolean resumed;

    private static void say(String text) {
        Log.i("Host", text);
    }

    private int pixels(int dp) {
        return Math.round(dp * getResources().getDisplayMetrics().density);
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        LinearLayout all = new LinearLayout(this);
        all.setOrientation(LinearLayout.VERTICAL);
        EditText search = new EditText(this);
        search.setInputType(InputType.TYPE_CLASS_TEXT);
        search.setImeOptions(EditorInfo.IME_ACTION_SEARCH);
        search.addTextChangedListener(this);
        search.setOnEditorActionListener((view, action, event) -> {
            say("action " + action + " for " + view.getText());
            return true;
        });
        all.addView(search, LinearLayout.LayoutParams.MATCH_PARENT, pixels(64));
        View board = new View(this);
        board.setFocusableInTouchMode(true);
        board.setOnClickListener(view -> say("board"));
        board.setOnKeyListener((view, code, event) -> {
            say("key " + event.getAction() + " " + code + " times " + event.getRepeatCount() + " "
                    + (event.isShiftPressed() ? "shift" : "plain"));
            if (code == KeyEvent.KEYCODE_P && event.getAction() == KeyEvent.ACTION_DOWN) {
                view.requestPointerCapture();
            }
            return code != KeyEvent.KEYCODE_BACK;
        });
        board.setOnHoverListener((view, event) -> {
            say("hover " + event.getActionMasked() + " " + event.isFromSource(InputDevice.SOURCE_MOUSE) + " "
                    + Math.round(event.getX()) + " " + Math.round(event.getRawY()));
            return true;
        });
        board.setOnCapturedPointerListener((view, event) -> {
            say("captured " + event.getActionMasked() + " " + event.isFromSource(InputDevice.SOURCE_MOUSE_RELATIVE)
                    + " " + event.getX() + " " + event.getY() + " buttons " + event.getButtonState() + " "
                    + event.getActionButton() + " wheel " + event.getAxisValue(MotionEvent.AXIS_VSCROLL));
            return true;
        });
        board.setOnGenericMotionListener((view, event) -> {
            if (event.getAction() == MotionEvent.ACTION_SCROLL) {
                say("scroll " + event.getAxisValue(MotionEvent.AXIS_VSCROLL));
            }
            return true;
        });
        all.addView(board, new LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, 0, 1));
        setContentView(all);
        board.requestFocus();
    }

    @Override
    protected void onResume() {
        super.onResume();
        say("resume");
        resumed = true;
    }

    @Override
    protected void onPause() {
        super.onPause();
        say("pause");
        resumed = false;
    }

    @Override
    protected void onStop() {
        super.onStop();
        say("stop");
    }

    @Override
    protected void onRestart() {
        super.onRestart();
        say("restart");
    }

    @Override
    public void onTrimMemory(int level) {
        super.onTrimMemory(level);
        say("trim " + level);
    }

    @Override
    public void onWindowFocusChanged(boolean has) {
        super.onWindowFocusChanged(has);
        // The window loses the focus at some moment after the stop, which is not the same each time.
        if (resumed) {
            say("focus " + has);
        }
    }

    @Override
    public void onPointerCaptureChanged(boolean has) {
        super.onPointerCaptureChanged(has);
        say("capture " + has);
    }

    @Override
    public void beforeTextChanged(CharSequence text, int start, int count, int after) {
    }

    @Override
    public void onTextChanged(CharSequence text, int start, int before, int count) {
        say("text " + text);
    }

    @Override
    public void afterTextChanged(Editable text) {
    }
}
