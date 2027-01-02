package com.example.facts;

import android.content.Context;
import android.content.pm.FeatureInfo;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.database.Cursor;
import android.net.Uri;
import android.provider.CalendarContract;
import android.provider.CallLog;
import android.provider.ContactsContract.CommonDataKinds.Phone;
import android.provider.Telephony;
import java.util.ArrayList;
import java.util.List;

/** What is on the phone: features, apps, and what its person has saved. */
final class Saved {
    private Saved() {}

    static void ask(Table table, Context context) {
        PackageManager packages = context.getPackageManager();
        for (FeatureInfo feature : packages.getSystemAvailableFeatures()) {
            if (feature.name != null) {
                String fact = "features." + feature.name;
                table.ask(fact, "getSystemAvailableFeatures", () -> "yes");
                table.ask(fact, "hasSystemFeature", () -> packages.hasSystemFeature(feature.name) ? "yes" : "no");
            }
        }
        for (PackageInfo one : packages.getInstalledPackages(0)) {
            if (!one.packageName.equals(context.getPackageName())) {
                String fact = "apps." + one.packageName;
                table.ask(fact, "getInstalledPackages", () -> described(packages, one));
                table.ask(fact, "getPackageInfo", () -> described(packages, packages.getPackageInfo(one.packageName, 0)));
            }
        }
        table.ask("contacts", "ContentResolver", () -> rows(context, Phone.CONTENT_URI, Phone.DISPLAY_NAME, Phone.NUMBER));
        table.ask("calls", "ContentResolver", () -> rows(context, CallLog.Calls.CONTENT_URI, CallLog.Calls.NUMBER, CallLog.Calls.DURATION));
        table.ask("calendar", "ContentResolver", () -> rows(context, CalendarContract.Events.CONTENT_URI, CalendarContract.Events.TITLE,
                CalendarContract.Events.DTSTART));
        table.ask("messages", "ContentResolver", () -> rows(context, Telephony.Sms.CONTENT_URI, Telephony.Sms.ADDRESS, Telephony.Sms.BODY));
    }

    /** Lines in an order that is the same for all ways. */
    static String sorted(List<String> all) {
        List<String> out = new ArrayList<>(all);
        out.sort(null);
        return out.isEmpty() ? "none" : String.join(", ", out);
    }

    private static String described(PackageManager packages, PackageInfo one) {
        return one.applicationInfo.loadLabel(packages) + " " + one.versionName + " " + one.getLongVersionCode();
    }

    /** Two columns of each row. */
    private static String rows(Context context, Uri from, String first, String second) {
        List<String> out = new ArrayList<>();
        try (Cursor all = context.getContentResolver().query(from, new String[] {first, second}, null, null, null)) {
            while (all != null && all.moveToNext()) {
                out.add(all.getString(0) + " " + all.getString(1));
            }
        }
        return sorted(out);
    }
}
