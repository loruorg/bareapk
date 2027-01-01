package com.bareapk.shares;

import android.app.job.JobParameters;
import android.app.job.JobService;

/** A job whose service lives in the second process. */
public class Work extends JobService {
    @Override public boolean onStartJob(JobParameters parameters) {
        Shares.say("job " + parameters.getJobId());
        Far.tell(this, "worked");
        return false;
    }

    @Override public boolean onStopJob(JobParameters parameters) {
        return false;
    }
}
