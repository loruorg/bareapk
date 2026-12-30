package org.chromium.support_lib_boundary;

import java.lang.reflect.InvocationHandler;

/** Between a web view and the library {@code androidx.webkit}. It has only what the test needs. */
public interface WebViewProviderBoundaryInterface {
    void insertVisualStateCallback(long id, InvocationHandler callback);

    void addWebMessageListener(String name, String[] origins, InvocationHandler listener);

    InvocationHandler addDocumentStartJavaScript(String script, String[] origins);
}
