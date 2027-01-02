package com.bareapk.caller;

import android.app.Activity;
import android.content.ComponentName;
import android.net.Uri;
import android.os.Bundle;
import android.os.OutcomeReceiver;
import android.telecom.CallAttributes;
import android.telecom.CallControl;
import android.telecom.CallControlCallback;
import android.telecom.CallEndpoint;
import android.telecom.CallEventCallback;
import android.telecom.CallException;
import android.telecom.DisconnectCause;
import android.telecom.PhoneAccount;
import android.telecom.PhoneAccountHandle;
import android.telecom.TelecomManager;
import android.util.Log;
import java.util.ArrayList;
import java.util.List;
import java.util.function.Consumer;

/** Makes and takes calls over the network in its own screens, in both ways that Android has for it. */
public final class Caller extends Activity {
    static PhoneAccountHandle account;
    private static Caller own;
    private TelecomManager telecom;
    private int at;

    static void say(String text) {
        Log.i("Caller", text);
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        own = this;
        telecom = getSystemService(TelecomManager.class);
        say("telecom " + getPackageManager().hasSystemFeature("android.software.telecom"));
        try {
            PhoneAccountHandle open = new PhoneAccountHandle(new ComponentName(this, Open.class), "open");
            telecom.registerPhoneAccount(PhoneAccount.builder(open, "Open").setCapabilities(PhoneAccount.CAPABILITY_SELF_MANAGED).build());
        } catch (SecurityException e) {
            say("refused: " + e.getMessage());
        }
        account = new PhoneAccountHandle(new ComponentName(this, Line.class), "line");
        say("permitted " + telecom.isOutgoingCallPermitted(account) + " " + telecom.getPhoneAccount(account));
        telecom.registerPhoneAccount(PhoneAccount.builder(account, "Line").setCapabilities(PhoneAccount.CAPABILITY_SELF_MANAGED).build());
        PhoneAccount known = telecom.getPhoneAccount(account);
        say("permitted " + telecom.isOutgoingCallPermitted(account) + " " + telecom.isIncomingCallPermitted(account) + " "
                + known.getLabel() + " " + known.isEnabled() + " " + telecom.getOwnSelfManagedPhoneAccounts().size());
        step();
    }

    static void step() {
        own.next();
    }

    private void next() {
        Bundle inner = new Bundle(), extras = new Bundle();
        switch (at++) {
            case 0:
            case 1:
                inner.putString("text", at == 1 ? "hello" : "busy");
                extras.putParcelable(TelecomManager.EXTRA_PHONE_ACCOUNT_HANDLE, account);
                extras.putBundle(TelecomManager.EXTRA_OUTGOING_CALL_EXTRAS, inner);
                telecom.placeCall(Uri.parse("sip:anna@example.org"), extras);
                break;
            case 2:
                inner.putString("text", "good morning");
                extras.putParcelable(TelecomManager.EXTRA_INCOMING_CALL_ADDRESS, Uri.parse("sip:berta@example.org"));
                extras.putBundle(TelecomManager.EXTRA_INCOMING_CALL_EXTRAS, inner);
                telecom.addNewIncomingCall(account, extras);
                break;
            case 3:
            case 4:
                control();
                break;
            default:
                telecom.unregisterPhoneAccount(account);
                say("done " + telecom.isOutgoingCallPermitted(account));
        }
    }

    private static <T> OutcomeReceiver<T, CallException> then(String what, Runnable next) {
        return new OutcomeReceiver<>() {
            @Override
            public void onResult(T result) {
                say(what + " ok");
                next.run();
            }

            @Override
            public void onError(CallException error) {
                say(what + " failed " + error.getCode());
                next.run();
            }
        };
    }

    private void control() {
        telecom.registerPhoneAccount(PhoneAccount.builder(account, "Line")
                .setCapabilities(PhoneAccount.CAPABILITY_SUPPORTS_TRANSACTIONAL_OPERATIONS).build());
        CallAttributes attributes = new CallAttributes.Builder(account, CallAttributes.DIRECTION_OUTGOING, "Carla", Uri.parse("sip:carla@example.org")).build();
        telecom.addCall(attributes, getMainExecutor(), new OutcomeReceiver<CallControl, CallException>() {
            @Override
            public void onResult(CallControl control) {
                say("control " + telecom.isInCall());
                calls = control;
            }

            @Override
            public void onError(CallException error) {
                say("no control " + error);
            }
        }, new Orders(), new Events());
    }

    private CallControl calls;

    private static final class Orders implements CallControlCallback {
        @Override
        public void onSetActive(Consumer<Boolean> done) {}

        @Override
        public void onSetInactive(Consumer<Boolean> done) {}

        @Override
        public void onAnswer(int video, Consumer<Boolean> done) {}

        @Override
        public void onDisconnect(DisconnectCause cause, Consumer<Boolean> done) {}

        @Override
        public void onCallStreamingStarted(Consumer<Boolean> done) {}
    }

    private final class Events implements CallEventCallback {
        private CallEndpoint now;
        /** What the events said before the answer. Both come by ways of their own, so no one is always the first. Null without a question. */
        private List<Runnable> early;

        private void afterAnswer(Runnable work) {
            if (early == null) work.run();
            else early.add(work);
        }

        private void answered() {
            List<Runnable> all = early;
            early = null;
            all.forEach(Runnable::run);
        }

        @Override
        public void onCallEndpointChanged(CallEndpoint to) {
            afterAnswer(() -> {
                say("sound goes to " + to.getEndpointName());
                now = to;
            });
        }

        @Override
        public void onAvailableCallEndpointsChanged(List<CallEndpoint> all) {
            afterAnswer(() -> ways(all));
        }

        private void ways(List<CallEndpoint> all) {
            say("ways " + all.size() + " " + all.contains(now));
            if (now.getEndpointType() == CallEndpoint.TYPE_SPEAKER) return;
            CallEndpoint speaker = all.get(1 - all.indexOf(now));
            calls.setActive(getMainExecutor(), then("active", () -> {
                early = new ArrayList<>();
                calls.requestCallEndpointChange(speaker, getMainExecutor(), then("speaker", this::answered));
            }));
        }

        @Override
        public void onMuteStateChanged(boolean isMuted) {
            afterAnswer(this::end);
        }

        private void end() {
            if (now.getEndpointType() != CallEndpoint.TYPE_SPEAKER) return;
            calls.disconnect(new DisconnectCause(DisconnectCause.LOCAL), getMainExecutor(), then("end", () -> {
                say("in a call " + telecom.isInCall());
                next();
            }));
        }

        @Override
        public void onCallStreamingFailed(int reason) {}

        @Override
        public void onEvent(String event, Bundle extras) {}
    }
}
