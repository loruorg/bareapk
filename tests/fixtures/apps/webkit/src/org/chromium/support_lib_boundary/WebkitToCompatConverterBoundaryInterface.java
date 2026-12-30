package org.chromium.support_lib_boundary;

import android.webkit.WebSettings;
import java.lang.reflect.InvocationHandler;

/** Between a web view and the library {@code androidx.webkit}. It has only what the test needs. */
public interface WebkitToCompatConverterBoundaryInterface {
    InvocationHandler convertSettings(WebSettings settings);
}
