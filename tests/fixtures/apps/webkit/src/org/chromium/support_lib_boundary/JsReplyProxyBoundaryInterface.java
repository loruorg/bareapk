package org.chromium.support_lib_boundary;

/** Between a web view and the library {@code androidx.webkit}. It has only what the test needs. */
public interface JsReplyProxyBoundaryInterface {
    void postMessage(String text);
}
