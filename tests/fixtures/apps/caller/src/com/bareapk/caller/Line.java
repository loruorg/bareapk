package com.bareapk.caller;

import android.net.Uri;
import android.telecom.CallAudioState;
import android.telecom.Connection;
import android.telecom.ConnectionRequest;
import android.telecom.ConnectionService;
import android.telecom.DisconnectCause;
import android.telecom.PhoneAccountHandle;
import android.telecom.TelecomManager;

/** The calls of the app over the network. */
public final class Line extends ConnectionService {
    @Override
    public void onCreate() {
        super.onCreate();
        Caller.say("line opens");
    }

    @Override
    public void onDestroy() {
        Caller.say("line closes, in a call " + getSystemService(TelecomManager.class).isInCall());
        super.onDestroy();
        Caller.step();
    }

    @Override
    public Connection onCreateOutgoingConnection(PhoneAccountHandle account, ConnectionRequest request) {
        String text = request.getExtras().getString("text");
        Caller.say("call to " + request.getAddress() + " " + text + " " + request.getAccountHandle().equals(Caller.account));
        if ("busy".equals(text)) return Connection.createFailedConnection(new DisconnectCause(DisconnectCause.BUSY));
        return new Talk(request.getAddress(), false);
    }

    @Override
    public Connection onCreateIncomingConnection(PhoneAccountHandle account, ConnectionRequest request) {
        Caller.say("call from " + request.getAddress() + " " + request.getExtras().getBundle(TelecomManager.EXTRA_INCOMING_CALL_EXTRAS).getString("text"));
        return new Talk(request.getAddress(), true);
    }

    private final class Talk extends Connection {
        private int told;

        Talk(Uri other, boolean rings) {
            setConnectionProperties(PROPERTY_SELF_MANAGED);
            setConnectionCapabilities(CAPABILITY_MUTE);
            setAddress(other, TelecomManager.PRESENTATION_ALLOWED);
            setAudioModeIsVoip(true);
            if (rings) setRinging();
            else setDialing();
        }

        @Override
        public void onShowIncomingCallUi() {
            Caller.say("it rings");
        }

        @Override
        public void onCallAudioStateChanged(CallAudioState state) {
            boolean isLoud = state.getRoute() == CallAudioState.ROUTE_SPEAKER;
            Caller.say("sound " + state.getRoute() + " of " + state.getSupportedRouteMask() + " in a call "
                    + getSystemService(TelecomManager.class).isInCall());
            if (!isLoud) {
                setActive();
                setAudioRoute(CallAudioState.ROUTE_SPEAKER);
                return;
            }
            setDisconnected(new DisconnectCause(DisconnectCause.LOCAL));
            destroy();
        }
    }
}
