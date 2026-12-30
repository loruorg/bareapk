package com.bareapk.webkit;

import android.net.Uri;
import android.webkit.WebView;
import java.lang.reflect.InvocationHandler;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.lang.reflect.Proxy;
import java.util.Arrays;
import java.util.List;
import java.util.function.Consumer;
import org.chromium.support_lib_boundary.JsReplyProxyBoundaryInterface;
import org.chromium.support_lib_boundary.VisualStateCallbackBoundaryInterface;
import org.chromium.support_lib_boundary.WebMessageBoundaryInterface;
import org.chromium.support_lib_boundary.WebMessageListenerBoundaryInterface;
import org.chromium.support_lib_boundary.WebSettingsBoundaryInterface;
import org.chromium.support_lib_boundary.WebViewProviderBoundaryInterface;
import org.chromium.support_lib_boundary.WebViewProviderFactoryBoundaryInterface;
import org.chromium.support_lib_boundary.WebkitToCompatConverterBoundaryInterface;

/** Reaches the web view as the library {@code androidx.webkit} does. */
final class Library {
    private final WebViewProviderFactoryBoundaryInterface factory;
    private final Consumer<String> say;

    Library(Consumer<String> say) throws ReflectiveOperationException {
        this.say = say;
        Class<?> entry = Class.forName("org.chromium.support_lib_glue.SupportLibReflectionUtil", false,
                WebView.getWebViewClassLoader());
        Method make = entry.getDeclaredMethod("createWebViewProviderFactory");
        factory = view(WebViewProviderFactoryBoundaryInterface.class, make.invoke(null));
    }

    private static <T> T view(Class<T> type, Object handler) {
        return type.cast(Proxy.newProxyInstance(Library.class.getClassLoader(), new Class<?>[] {type},
                (InvocationHandler) handler));
    }

    /** The other side has classes of its own, so a method is looked up again by its name and types. */
    private static InvocationHandler handlerOf(Object own) {
        return (proxy, method, arguments) -> {
            Class<?> type = Class.forName(method.getDeclaringClass().getName(), true, Library.class.getClassLoader());
            try {
                return type.getDeclaredMethod(method.getName(), method.getParameterTypes()).invoke(own, arguments);
            } catch (InvocationTargetException e) {
                throw e.getTargetException();
            }
        };
    }

    /** Prepares a view. The page that it loads next can use {@code own}, and has {@code early}. */
    void prepare(WebView web) {
        List<String> features = Arrays.asList(factory.getSupportedFeatures());
        say.accept("features " + features.contains("WEB_MESSAGE_LISTENER") + features.contains("DOCUMENT_START_SCRIPT:1")
                + features.contains("NO_SUCH_FEATURE"));
        WebkitToCompatConverterBoundaryInterface converter =
                view(WebkitToCompatConverterBoundaryInterface.class, factory.getWebkitToCompatConverter());
        WebSettingsBoundaryInterface settings =
                view(WebSettingsBoundaryInterface.class, converter.convertSettings(web.getSettings()));
        settings.setForceDarkBehavior(1);
        say.accept("dark " + settings.getForceDarkBehavior() + " " + settings.isAlgorithmicDarkeningAllowed());
        WebViewProviderBoundaryInterface provider =
                view(WebViewProviderBoundaryInterface.class, factory.createWebView(web));
        WebMessageListenerBoundaryInterface listener = (view, message, origin, isMainFrame, reply) -> {
            String text = view(WebMessageBoundaryInterface.class, message).getData();
            say.accept("heard " + text + " " + origin + " " + isMainFrame + " " + (view == web));
            view(JsReplyProxyBoundaryInterface.class, reply).postMessage("to page");
        };
        provider.addWebMessageListener("own", new String[] {"https://bareapk.test"}, handlerOf(listener));
        provider.addWebMessageListener("far", new String[] {"https://other.test"}, handlerOf(listener));
        provider.addDocumentStartJavaScript("globalThis.early = 'early ' + document.readyState", new String[] {"*"});
    }

    void whenDrawn(WebView web, Runnable then) {
        VisualStateCallbackBoundaryInterface callback = id -> {
            say.accept("drawn " + id);
            then.run();
        };
        view(WebViewProviderBoundaryInterface.class, factory.createWebView(web))
                .insertVisualStateCallback(7, handlerOf(callback));
    }
}
