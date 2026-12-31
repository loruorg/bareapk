package com.bareapk.away;

import android.app.Activity;
import android.app.ActivityManager;
import android.content.Intent;
import android.media.AudioManager;
import android.os.Bundle;
import android.util.Log;

/** Opens the home screen and comes back by itself. */
public class Away extends Activity {
    private int times;

    private static void log(String text) {
        Log.i("Away", text);
    }

    /** Which activity each task shows, the highest first. */
    private void logTasks() {
        ActivityManager manager = getSystemService(ActivityManager.class);
        StringBuilder all = new StringBuilder("tasks");
        for (ActivityManager.RunningTaskInfo task : manager.getRunningTasks(5)) {
            all.append(' ').append(task.topActivity.getClassName()).append(' ').append(task.numActivities);
        }
        int own = manager.getAppTasks().get(0).getTaskInfo().taskId;
        log(all + ", own " + (own == getTaskId()) + ", recent " + manager.getRecentTasks(5, 0).size());
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        AudioManager audio = getSystemService(AudioManager.class);
        audio.addOnModeChangedListener(Runnable::run, mode -> log("mode " + mode));
        audio.setMode(AudioManager.MODE_IN_COMMUNICATION);
    }

    @Override
    protected void onResume() {
        super.onResume();
        log("resume");
        if (++times == 2) {
            finish();
            return;
        }
        logTasks();
        Intent home = new Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_HOME);
        startActivity(home.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK));
    }

    @Override
    protected void onStop() {
        super.onStop();
        log("stop");
        if (times == 1) {
            logTasks();
            getSystemService(ActivityManager.class).moveTaskToFront(getTaskId(), 0);
        }
    }

    @Override
    protected void onRestart() {
        super.onRestart();
        log("restart");
    }
}
