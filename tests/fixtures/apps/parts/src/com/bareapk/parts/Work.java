package com.bareapk.parts;

import android.app.job.JobParameters;
import android.app.job.JobService;
import java.util.Arrays;

public final class Work extends JobService {
    static Runnable whenDone;

    @Override
    public boolean onStartJob(JobParameters parameters) {
        Say.it("job " + parameters.getJobId() + " " + parameters.getExtras().getString("text"));
        if (parameters.getTriggeredContentUris() != null) {
            Say.it("changed " + Arrays.toString(parameters.getTriggeredContentUris()) + " of "
                    + Arrays.toString(parameters.getTriggeredContentAuthorities()));
        }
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
