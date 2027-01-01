package com.bareapk.caller;

import android.telecom.ConnectionService;

/** Everybody could bind this one, so Android refuses it. */
public final class Open extends ConnectionService {}
