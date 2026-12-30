package org.chromium.support_lib_boundary;

import android.net.Uri;
import android.webkit.WebView;
import java.lang.reflect.InvocationHandler;

/** Between a web view and the library {@code androidx.webkit}. It has only what the test needs. */
public interface WebMessageListenerBoundaryInterface {
    void onPostMessage(WebView view, InvocationHandler message, Uri origin, boolean isMainFrame, InvocationHandler reply);
}
