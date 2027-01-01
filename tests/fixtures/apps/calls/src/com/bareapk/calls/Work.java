package com.bareapk.calls;

import static com.bareapk.calls.Far.say;

import android.app.Application;
import android.app.job.JobParameters;
import android.app.job.JobService;
import android.os.Handler;
import android.os.Looper;

/** Work that the system starts in a process of its own. */
public class Work extends JobService {
    @Override public boolean onStartJob(JobParameters parameters) {
        say("job " + parameters.getJobId() + " in " + Application.getProcessName() + " with "
                + parameters.getExtras().getString("text"));
        new Handler(Looper.getMainLooper()).postDelayed(() -> jobFinished(parameters, false), 100);
        return true;
    }

    @Override public boolean onStopJob(JobParameters parameters) {
        say("job stops");
        return false;
    }

    @Override public void onDestroy() {
        super.onDestroy();
        say("work is over");
    }
}
