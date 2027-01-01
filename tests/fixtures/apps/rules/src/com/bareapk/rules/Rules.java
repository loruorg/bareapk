package com.bareapk.rules;

import android.accounts.Account;
import android.accounts.AccountManager;
import android.accounts.AccountManagerFuture;
import android.accounts.AuthenticatorException;
import android.accounts.OperationCanceledException;
import android.app.Activity;
import android.app.AlarmManager;
import android.app.AlarmManager.AlarmClockInfo;
import android.app.AutomaticZenRule;
import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationChannelGroup;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.PackageManager;
import android.media.AudioManager;
import android.net.ConnectivityManager;
import android.net.NetworkInfo;
import android.net.Uri;
import android.os.Bundle;
import android.os.Handler;
import android.os.PowerManager;
import android.os.SystemClock;
import android.service.notification.Condition;
import android.util.Log;
import java.io.IOException;
import java.util.ArrayList;
import java.util.List;

/** Meets rules of the system that an app hears of only on a device: limits, permissions and the state of things. */
public final class Rules extends Activity {
    private final Handler handler = new Handler();
    private NotificationManager notifications;
    private AlarmManager alarms;
    private boolean isAwake;
    private boolean isLate;

    /** Something that can be switched on. */
    public static final class Part extends BroadcastReceiver {
        @Override
        public void onReceive(Context context, Intent intent) {}
    }

    private interface Step {
        void run();
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        notifications = getSystemService(NotificationManager.class);
        alarms = getSystemService(AlarmManager.class);
        properties();
        receivers();
        channels();
        clocks();
        parts();
        quiet();
    }

    /** What the manifest tells libraries. */
    private void properties() {
        PackageManager packages = getPackageManager();
        try {
            say("level " + packages.getProperty("com.bareapk.rules.LEVEL", getPackageName()).getInteger() + " "
                    + packages.getProperty("com.bareapk.rules.WIDE", getComponentName()).getBoolean() + " "
                    + packages.queryActivityProperty("com.bareapk.rules.WIDE").size());
            packages.getProperty("com.bareapk.rules.WIDE", getPackageName());
        } catch (PackageManager.NameNotFoundException e) {
            say("no such property");
        }
        say("alone: " + thrown(() -> packages.getPackageInstaller().uninstall("com.example", work(8).getIntentSender())));
    }

    /** A receiver for the state of something gets the last one at once. */
    private void receivers() {
        say("no flag: " + thrown(() -> registerReceiver(new Part(), new IntentFilter("com.bareapk.rules.PING"))));
        Intent now = registerReceiver(null, new IntentFilter(ConnectivityManager.CONNECTIVITY_ACTION));
        NetworkInfo network = now.getParcelableExtra("networkInfo", NetworkInfo.class);
        say("network " + network.getTypeName() + " "
                + (network.isConnected() != now.getBooleanExtra("noConnectivity", false)));
        NetworkInfo mobile = getSystemService(ConnectivityManager.class).getNetworkInfo(ConnectivityManager.TYPE_MOBILE);
        say("mobile " + mobile.isConnected());
        registerReceiver(new BroadcastReceiver() {
            @Override
            public void onReceive(Context context, Intent intent) {
                say("sound " + intent.getIntExtra(AudioManager.EXTRA_RINGER_MODE, -1) + " " + isInitialStickyBroadcast());
                unregisterReceiver(this);
            }
        }, new IntentFilter(AudioManager.RINGER_MODE_CHANGED_ACTION));
    }

    private Notification notification(String channel, long timeout) {
        return new Notification.Builder(this, channel).setSmallIcon(android.R.drawable.ic_dialog_info)
                .setContentTitle(channel).setTimeoutAfter(timeout).build();
    }

    private void channels() {
        notifications.createNotificationChannelGroup(new NotificationChannelGroup("g", "Group"));
        NotificationChannel one = new NotificationChannel("one", "One", NotificationManager.IMPORTANCE_LOW);
        one.setGroup("g");
        NotificationChannel off = new NotificationChannel("off", "Off", NotificationManager.IMPORTANCE_NONE);
        notifications.createNotificationChannels(List.of(one, off));
        NotificationChannel lost = new NotificationChannel("lost", "Lost", NotificationManager.IMPORTANCE_LOW);
        lost.setGroup("nowhere");
        say("group: " + thrown(() -> notifications.createNotificationChannel(lost)));
        for (String channel : new String[] {"one", "off", "unknown"}) {
            notifications.notify(channel, 1, notification(channel, 0));
            say("shown " + channel + " " + notifications.getActiveNotifications().length);
        }
        say("members " + notifications.getNotificationChannelGroup("g").getChannels().size());
        notifications.deleteNotificationChannelGroup("g");
        say("deleted " + notifications.getNotificationChannel("one") + " " + notifications.getActiveNotifications().length);
        say("default: " + thrown(() -> notifications.deleteNotificationChannel(NotificationChannel.DEFAULT_CHANNEL_ID)));
        NotificationChannel two = new NotificationChannel("two", "Two", NotificationManager.IMPORTANCE_LOW);
        notifications.createNotificationChannel(two);
        for (int id = 0; id < 60; id++) {
            notifications.notify(id, notification("two", 0));
        }
        say("most " + notifications.getActiveNotifications().length);
        notifications.cancelAll();
        notifications.notify(1, notification("two", 200));
        handler.postDelayed(() -> say("after a while " + notifications.getActiveNotifications().length), 600);
    }

    private PendingIntent work(int number) {
        Intent intent = new Intent("com.bareapk.rules.WORK").setPackage(getPackageName());
        return PendingIntent.getBroadcast(this, number, intent, PendingIntent.FLAG_IMMUTABLE);
    }

    private void clocks() {
        long day = System.currentTimeMillis() + 86_400_000;
        alarms.setAlarmClock(new AlarmClockInfo(day + 5000, null), work(1));
        alarms.setAlarmClock(new AlarmClockInfo(day, null), work(2));
        say("next clock " + (alarms.getNextAlarmClock().getTriggerTime() - day));
        alarms.cancel(work(2));
        say("next clock " + (alarms.getNextAlarmClock().getTriggerTime() - day));
        int count = 0;
        try {
            for (int number = 0; number < 600; number++) {
                alarms.set(AlarmManager.ELAPSED_REALTIME, Long.MAX_VALUE, work(number));
                count++;
            }
        } catch (IllegalStateException e) {
            say("alarms " + count + " " + e.getMessage().startsWith("Maximum limit of concurrent alarms 500 reached"));
        }
        alarms.cancelAll();
        say("no clock " + alarms.getNextAlarmClock());
    }

    /** Others hear when a part of the app is switched on. */
    private void parts() {
        IntentFilter filter = new IntentFilter(Intent.ACTION_PACKAGE_CHANGED);
        filter.addDataScheme("package");
        registerReceiver(new BroadcastReceiver() {
            @Override
            public void onReceive(Context context, Intent intent) {
                String[] names = intent.getStringArrayExtra(Intent.EXTRA_CHANGED_COMPONENT_NAME_LIST);
                say("changed " + intent.getData() + " " + names[0]);
                unregisterReceiver(this);
            }
        }, filter);
        getPackageManager().setComponentEnabledSetting(new ComponentName(this, Part.class),
                PackageManager.COMPONENT_ENABLED_STATE_ENABLED, PackageManager.DONT_KILL_APP);
    }

    /** Only a person can let an app keep the device quiet. */
    private void quiet() {
        AudioManager audio = getSystemService(AudioManager.class);
        say("silent: " + thrown(() -> audio.setRingerMode(AudioManager.RINGER_MODE_SILENT)));
        say("quiet: " + thrown(() ->
                notifications.setInterruptionFilter(NotificationManager.INTERRUPTION_FILTER_PRIORITY)));
        registerReceiver(new BroadcastReceiver() {
            @Override
            public void onReceive(Context context, Intent intent) {
                unregisterReceiver(this);
                allowed();
            }
        }, new IntentFilter(NotificationManager.ACTION_NOTIFICATION_POLICY_ACCESS_GRANTED_CHANGED));
        handler.postDelayed(this::accounts, 900);
    }

    /** The answer of an authenticator goes to the caller, without what is not for the caller. */
    private void accounts() {
        AccountManager manager = AccountManager.get(this);
        // These news have no order with the answers, but the last one comes after all of them.
        List<Integer> counts = new ArrayList<>();
        manager.addOnAccountsUpdatedListener(accounts -> {
            counts.add(accounts.length);
            if (accounts.length == 0) counts.forEach(count -> say("accounts " + count));
        }, handler, false);
        say("not ours: " + thrown(() -> manager.getPassword(new Account("ada", "com.example"))));
        manager.addAccount(Accounts.TYPE, null, null, null, null, first -> {
            say("one step: " + failed(first));
            manager.startAddAccountSession(Accounts.TYPE, null, null, null, null, second -> {
                Bundle answer = result(second);
                Bundle session = answer.getBundle(AccountManager.KEY_ACCOUNT_SESSION_BUNDLE);
                say("session " + session.getString("secret") + " " + answer.getString(AccountManager.KEY_PASSWORD));
                manager.finishSession(session, null, third -> {
                    Account account = new Account(result(third).getString(AccountManager.KEY_ACCOUNT_NAME), Accounts.TYPE);
                    say("added " + account.name + " " + manager.getPassword(account) + " "
                            + manager.getAccountVisibility(account, getPackageName()));
                    say("removed " + manager.removeAccountExplicitly(account));
                    handler.postDelayed(
                            () -> say("waits " + notifications.isNotificationPolicyAccessGranted()), 100);
                }, handler);
            }, handler);
        }, handler);
    }

    private static Bundle result(AccountManagerFuture<Bundle> future) {
        try {
            return future.getResult();
        } catch (OperationCanceledException | IOException | AuthenticatorException e) {
            throw new IllegalStateException(e);
        }
    }

    private static String failed(AccountManagerFuture<Bundle> future) {
        try {
            return "nothing " + future.getResult();
        } catch (OperationCanceledException | IOException | AuthenticatorException e) {
            Throwable last = e;
            while (last.getCause() != null) {
                last = last.getCause();
            }
            return last.getMessage();
        }
    }

    private void allowed() {
        notifications.setInterruptionFilter(NotificationManager.INTERRUPTION_FILTER_ALARMS);
        say("filter " + notifications.getCurrentInterruptionFilter());
        notifications.setInterruptionFilter(NotificationManager.INTERRUPTION_FILTER_ALL);
        NotificationManager.Policy policy =
                new NotificationManager.Policy(NotificationManager.Policy.PRIORITY_CATEGORY_CALLS, 0, 0);
        notifications.setNotificationPolicy(policy);
        say("policy " + notifications.getNotificationPolicy().priorityCategories);
        Uri night = Uri.parse("condition://night");
        String id = notifications.addAutomaticZenRule(new AutomaticZenRule("Night", null,
                new ComponentName(this, Rules.class), night, null,
                NotificationManager.INTERRUPTION_FILTER_PRIORITY, true));
        notifications.setAutomaticZenRuleState(id, new Condition(night, "", Condition.STATE_TRUE));
        say("rule " + notifications.getAutomaticZenRules().get(id).getName() + " "
                + notifications.getCurrentInterruptionFilter());
        say("removed " + notifications.removeAutomaticZenRule(id) + " " + notifications.getCurrentInterruptionFilter());
        sleep();
    }

    /** The end of the sleep and the alarm that waited for it have no order between them. */
    private void wake(Runnable seen) {
        seen.run();
        if (isAwake && isLate) {
            say("sleeps false");
            say("late alarm");
        }
    }

    /** While the device sleeps, only alarms come that ask for it. */
    private void sleep() {
        PowerManager power = getSystemService(PowerManager.class);
        registerReceiver(new BroadcastReceiver() {
            @Override
            public void onReceive(Context context, Intent intent) {
                if (!power.isDeviceIdleMode()) {
                    unregisterReceiver(this);
                    wake(() -> isAwake = true);
                    return;
                }
                say("sleeps true");
                long soon = SystemClock.elapsedRealtime() + 50;
                alarms.setExact(AlarmManager.ELAPSED_REALTIME, soon, "late",
                        () -> wake(() -> isLate = !power.isDeviceIdleMode()), handler);
                Intent work = new Intent("com.bareapk.rules.WORK").setPackage(getPackageName());
                registerReceiver(new BroadcastReceiver() {
                    @Override
                    public void onReceive(Context context, Intent intent) {
                        say("alarm in the sleep");
                    }
                }, new IntentFilter(work.getAction()), RECEIVER_NOT_EXPORTED);
                alarms.setExactAndAllowWhileIdle(AlarmManager.ELAPSED_REALTIME, soon + 50, work(7));
            }
        }, new IntentFilter(PowerManager.ACTION_DEVICE_IDLE_MODE_CHANGED));
        say("awake");
    }

    private static String thrown(Step step) {
        try {
            step.run();
            return "nothing";
        } catch (RuntimeException e) {
            String text = String.valueOf(e.getMessage());
            return e.getClass().getSimpleName() + " " + text.substring(0, Math.min(text.length(), 60));
        }
    }

    private static void say(String text) {
        Log.i("Rules", text);
    }
}
