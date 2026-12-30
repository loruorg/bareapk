package com.bareapk.parts;

import android.app.job.JobParameters;
import android.app.job.JobService;

public final class Work extends JobService {
    static Runnable whenDone;

    @Override
    public boolean onStartJob(JobParameters parameters) {
        Say.it("job " + parameters.getJobId() + " " + parameters.getExtras().getString("text"));
        jobFinished(parameters, false);
        whenDone.run();
        return true;
    }

    @Override
    public boolean onStopJob(JobParameters parameters) {
        Say.it("job stopped");
        return false;
    }
}
