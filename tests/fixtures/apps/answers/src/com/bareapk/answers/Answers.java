package com.bareapk.answers;

import android.app.Activity;
import android.app.ActivityManager;
import android.app.GameManager;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.WallpaperManager;
import android.app.usage.UsageStatsManager;
import android.content.BroadcastReceiver;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.ResolveInfo;
import android.graphics.Bitmap;
import android.hardware.biometrics.BiometricPrompt;
import android.hardware.display.DisplayManager;
import android.location.Address;
import android.location.Geocoder;
import android.location.Location;
import android.location.LocationManager;
import android.location.provider.ProviderProperties;
import android.media.AudioManager;
import android.media.MediaRoute2Info;
import android.media.MediaRouter2;
import android.media.RouteDiscoveryPreference;
import android.media.session.MediaController;
import android.media.session.MediaSession;
import android.net.Uri;
import android.os.BatteryManager;
import android.os.Bundle;
import android.os.CancellationSignal;
import android.os.IBinder;
import android.os.Parcel;
import android.os.RemoteException;
import android.os.SystemClock;
import android.os.UserManager;
import android.provider.AlarmClock;
import android.telephony.CarrierConfigManager;
import android.telephony.TelephonyManager;
import android.util.Log;
import android.util.Pair;
import android.util.Size;
import android.view.KeyCharacterMap;
import android.view.KeyEvent;
import android.view.autofill.AutofillManager;
import java.io.IOException;
import java.lang.reflect.Field;
import java.util.Arrays;
import java.util.List;

/** Asks services for things that this device does not have, or has in only one form. Each question has an answer at once. */
public final class Answers extends Activity {
    private static final int MUSIC = AudioManager.STREAM_MUSIC;

    private interface Question {
        Object ask() throws IOException;
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        soon("type", () -> getContentResolver().getType(Uri.parse("content://com.bareapk.nobody/1")));
        soon("charges", () -> getSystemService(BatteryManager.class).isCharging());
        soon("keys", () -> KeyCharacterMap.deviceHasKey(KeyEvent.KEYCODE_VOLUME_UP) + " "
                + KeyCharacterMap.deviceHasKey(KeyEvent.KEYCODE_BACK));
        soon("wallpaper", () -> getSystemService(WallpaperManager.class).getDesiredMinimumWidth()
                == Math.max(getDisplay().getMode().getPhysicalWidth(), getDisplay().getMode().getPhysicalHeight()));
        soon("game", () -> getSystemService(GameManager.class).getGameMode());
        soon("bucket", () -> getSystemService(UsageStatsManager.class).getAppStandbyBucket());
        soon("admin", () -> getSystemService(UserManager.class).isAdminUser());
        soon("emergency", () -> getSystemService(TelephonyManager.class).isEmergencyNumber("112") + " "
                + getSystemService(TelephonyManager.class).isEmergencyNumber("555"));
        soon("carrier", () -> getSystemService(CarrierConfigManager.class)
                .getConfigForSubId(1, CarrierConfigManager.KEY_CARRIER_VOLTE_AVAILABLE_BOOL).size());
        soon("autofill", () -> getSystemService(AutofillManager.class).getAutofillServiceComponentName());
        soon("history", () -> hidden(AutofillManager.class, "getFillEventHistory"));
        soon("sharable", () -> hidden(UserManager.class, "isCredentialSharableWithParent"));
        soon("least", () -> hidden(DisplayManager.class, "getMinimumBrightnessCurve"));
        soon("thumbnail", this::thumbnail);
        soon("service", this::service);
        soon("options", this::options);
        soon("channel", this::channel);
        soon("sound", this::sound);
        soon("route", this::route);
        soon("names", () -> {
            List<Address> found = new Geocoder(this).getFromLocation(52.5, 13.4, 1);
            return Geocoder.isPresent() + " " + found.size();
        });
        soon("mock", () -> {
            getSystemService(LocationManager.class).setTestProviderLocation("gps", at(52.5));
            return "";
        });
        startForegroundService(new Intent(this, Copy.class));
        getWindow().getDecorView().post(this::places);
    }

    /** A method that is not in the SDK, and that apps call all the same. */
    private <T> Object hidden(Class<T> manager, String name) {
        try {
            Object out = manager.getMethod(name).invoke(getSystemService(manager));
            return out instanceof Pair<?, ?> both
                    ? Arrays.toString((float[]) both.first) + " " + Arrays.toString((float[]) both.second)
                    : out;
        } catch (ReflectiveOperationException e) {
            return e.getCause() == null ? e : e.getCause();
        }
    }

    /** A service is a binder of another process. It can be called by number, as machine code does. */
    private String service() {
        Parcel data = Parcel.obtain();
        Parcel reply = Parcel.obtain();
        try {
            Class<?> manager = Class.forName("android.os.ServiceManager");
            IBinder power = (IBinder) manager.getMethod("getService", String.class).invoke(null, POWER_SERVICE);
            Class<?> stub = Class.forName("android.os.IPowerManager$Stub");
            Field number = stub.getDeclaredField("TRANSACTION_isInteractive");
            number.setAccessible(true);
            data.writeInterfaceToken(power.getInterfaceDescriptor());
            boolean isKnown = power.transact(number.getInt(null), data, reply, 0);
            reply.readException();
            Object service = stub.getMethod("asInterface", IBinder.class).invoke(null, power);
            return power.getClass().getName() + " " + power.getInterfaceDescriptor() + " " + isKnown + " " + reply.readInt()
                    + " " + power.transact(900, data, reply, 0) + " " + power.pingBinder() + " "
                    + service.getClass().getMethod("isInteractive").invoke(service) + " " + power.queryLocalInterface("rose");
        } catch (ReflectiveOperationException | RemoteException e) {
            return e.toString();
        } finally {
            data.recycle();
            reply.recycle();
        }
    }

    /** 192 dp on each side. The device keeps no task without an activity. */
    private String thumbnail() {
        ActivityManager activities = getSystemService(ActivityManager.class);
        Size size = activities.getAppTaskThumbnailSize();
        int side = Math.round(192 * getResources().getDisplayMetrics().density);
        Bitmap picture = Bitmap.createBitmap(side, side, Bitmap.Config.ARGB_8888);
        int task = activities.addAppTask(this, new Intent(this, Answers.class), null, picture);
        return size.equals(new Size(side, side)) + " " + task;
    }

    /** The activity that the app names comes first, and only once. */
    private String options() {
        Intent all = new Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER).setPackage(getPackageName());
        Intent[] own = {new Intent(this, Answers.class)};
        StringBuilder out = new StringBuilder();
        for (ResolveInfo info : getPackageManager().queryIntentActivityOptions(null, own, all, 0)) {
            out.append(info.activityInfo.name).append(' ').append(info.specificIndex);
        }
        ComponentName caller = getComponentName();
        return out + " " + getPackageManager().queryIntentActivityOptions(caller, null, all, 0).size();
    }

    private String channel() {
        NotificationManager notifications = getSystemService(NotificationManager.class);
        notifications.createNotificationChannel(
                new NotificationChannel("talk", "Talk", NotificationManager.IMPORTANCE_LOW));
        return notifications.getNotificationChannel("talk", "ada").getId() + " "
                + notifications.getNotificationChannel("none", "ada");
    }

    /** The volume of a session that plays here is that of the device. */
    private String sound() {
        MediaSession session = new MediaSession(this, "answers");
        MediaController controller = session.getController();
        controller.setVolumeTo(3, 0);
        controller.adjustVolume(AudioManager.ADJUST_RAISE, 0);
        MediaController.PlaybackInfo info = controller.getPlaybackInfo();
        session.release();
        return info.getCurrentVolume() + " " + info.getMaxVolume() + " " + getSystemService(AudioManager.class).getStreamVolume(MUSIC);
    }

    private String route() {
        MediaRouter2 router = MediaRouter2.getInstance(this);
        RouteDiscoveryPreference wanted =
                new RouteDiscoveryPreference.Builder(List.of(MediaRoute2Info.FEATURE_LIVE_AUDIO), false).build();
        router.registerRouteCallback(getMainExecutor(), new MediaRouter2.RouteCallback() {}, wanted);
        MediaRouter2.RoutingController system = router.getSystemController();
        system.setVolume(5);
        MediaRoute2Info speaker = system.getSelectedRoutes().get(0);
        return speaker.getName() + " " + speaker.isSystemRoute() + " " + system.getVolumeMax() + " "
                + getSystemService(AudioManager.class).getStreamVolume(MUSIC);
    }

    private static Location at(double latitude) {
        Location out = new Location("gps");
        out.setLatitude(latitude);
        out.setLongitude(13.4);
        out.setAccuracy(5);
        out.setTime(System.currentTimeMillis());
        out.setElapsedRealtimeNanos(SystemClock.elapsedRealtimeNanos());
        return out;
    }

    /** The device goes into a circle and leaves it. */
    private void places() {
        Intent near = new Intent("com.bareapk.answers.NEAR").setPackage(getPackageName());
        registerReceiver(new BroadcastReceiver() {
            @Override
            public void onReceive(Context context, Intent intent) {
                boolean entering = intent.getBooleanExtra(LocationManager.KEY_PROXIMITY_ENTERING, false);
                say("near " + entering);
                if (entering) {
                    LocationManager locations = getSystemService(LocationManager.class);
                    soon("no test", () -> {
                        locations.setTestProviderLocation("gps", at(53));
                        return "";
                    });
                    locations.addTestProvider("gps", new ProviderProperties.Builder().build());
                    locations.setTestProviderLocation("gps", at(53));
                } else {
                    Location last = getSystemService(LocationManager.class).getLastKnownLocation("gps");
                    say("last " + last.getLatitude() + " " + last.isMock());
                    finger();
                }
            }
        }, new IntentFilter(near.getAction()), RECEIVER_NOT_EXPORTED);
        PendingIntent intent = PendingIntent.getBroadcast(this, 1, near, PendingIntent.FLAG_MUTABLE);
        getSystemService(LocationManager.class).addProximityAlert(52.5, 13.4, 100, -1, intent);
        say("ready");
    }

    /** An app that asks for a finger without a look at the hardware hears why there is none. */
    private void finger() {
        BiometricPrompt prompt = new BiometricPrompt.Builder(this).setTitle("Answers")
                .setNegativeButton("No", getMainExecutor(), (dialog, which) -> {}).build();
        prompt.authenticate(new CancellationSignal(), getMainExecutor(), new BiometricPrompt.AuthenticationCallback() {
            @Override
            public void onAuthenticationError(int code, CharSequence text) {
                say("finger " + code);
                timer();
            }
        });
    }

    /** The clock of the device rings over the app after a second. */
    private void timer() {
        Intent timer = new Intent(AlarmClock.ACTION_SET_TIMER).putExtra(AlarmClock.EXTRA_LENGTH, 1)
                .putExtra(AlarmClock.EXTRA_MESSAGE, "Tea").putExtra(AlarmClock.EXTRA_SKIP_UI, true);
        say("clock " + timer.resolveActivity(getPackageManager()).getPackageName());
        startActivity(timer);
    }

    private static void soon(String name, Question question) {
        long start = SystemClock.elapsedRealtime();
        String answer;
        try {
            answer = String.valueOf(question.ask());
        } catch (IOException | RuntimeException e) {
            answer = e.getClass().getSimpleName() + " " + e.getMessage();
        }
        say(name + " " + answer + (SystemClock.elapsedRealtime() - start > 5000 ? " after a long time" : ""));
    }

    static void say(String text) {
        Log.i("Answers", text);
    }
}
