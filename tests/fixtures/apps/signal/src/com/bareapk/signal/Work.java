package com.bareapk.signal;

import android.app.job.JobInfo;
import android.app.job.JobParameters;
import android.app.job.JobScheduler;
import android.app.job.JobService;
import android.content.ComponentName;
import android.content.Context;

/** Work that waits for the charger or for a free network, and goes on for as long as the phone has it. */
public class Work extends JobService {
    private static final int CHARGER = 1;
    private static final int FREE_NETWORK = 2;

    /** A job that has ended waits for its next time. */
    static void plan(Context context) {
        JobScheduler scheduler = context.getSystemService(JobScheduler.class);
        ComponentName service = new ComponentName(context, Work.class);
        if (scheduler.getPendingJob(CHARGER) == null) {
            scheduler.schedule(new JobInfo.Builder(CHARGER, service).setRequiresCharging(true).build());
        }
        if (scheduler.getPendingJob(FREE_NETWORK) == null) {
            scheduler.schedule(new JobInfo.Builder(FREE_NETWORK, service)
                    .setRequiredNetworkType(JobInfo.NETWORK_TYPE_UNMETERED).build());
        }
    }

    @Override
    public boolean onStartJob(JobParameters job) {
        Signal.hear("job " + job.getJobId() + " starts");
        return true;
    }

    @Override
    public boolean onStopJob(JobParameters job) {
        Signal.hear("job " + job.getJobId() + " stops " + job.getStopReason());
        return false;
    }
}
