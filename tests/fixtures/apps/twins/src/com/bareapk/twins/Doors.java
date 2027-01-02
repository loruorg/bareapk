package com.bareapk.twins;

import android.content.Context;
import android.os.IBinder;
import android.os.Parcel;
import java.lang.reflect.Constructor;
import java.lang.reflect.Method;

/** Calls services as another process does it: with a parcel, which the service unpacks. */
final class Doors {
    private Doors() {}

    private static IBinder service(String name) throws ReflectiveOperationException {
        return (IBinder) Class.forName("android.os.ServiceManager").getMethod("getService", String.class).invoke(null, name);
    }

    /** The side of a caller who has only the binder. */
    private static Object far(String name, String type) throws ReflectiveOperationException {
        Constructor<?> constructor = Class.forName(type + "$Stub$Proxy").getDeclaredConstructor(IBinder.class);
        constructor.setAccessible(true);
        return constructor.newInstance(service(name));
    }

    private static Object ask(Object service, String name) throws ReflectiveOperationException {
        Method method = service.getClass().getMethod(name);
        method.setAccessible(true);
        return method.invoke(service);
    }

    /** Names of services that do not say their interface to a parcel. */
    private static String silent() throws Exception {
        StringBuilder out = new StringBuilder();
        for (String name : (String[]) Class.forName("android.os.ServiceManager").getMethod("listServices").invoke(null)) {
            IBinder binder = service(name);
            Parcel data = Parcel.obtain();
            Parcel reply = Parcel.obtain();
            boolean knows = binder != null && binder.transact(IBinder.INTERFACE_TRANSACTION, data, reply, 0);
            if (!knows || !binder.getInterfaceDescriptor().equals(reply.readString())) {
                out.append(' ').append(name);
            }
        }
        return out.toString();
    }

    static void open(Context context) {
        try {
            Both.say("awake " + ask(far("power", "android.os.IPowerManager"), "isInteractive"));
            Both.say("kind " + ask(far("uimode", "android.app.IUiModeManager"), "getCurrentModeType"));
            Object windows = far("window", "android.view.IWindowManager");
            Method size = windows.getClass().getMethod("getInitialDisplayDensity", int.class);
            Both.say("same density " + (size.invoke(windows, 0).equals(context.getResources().getDisplayMetrics().densityDpi)));
            Both.say("silent" + silent());
        } catch (Exception e) {
            Both.say("lost " + e + " " + e.getCause());
        }
    }
}
