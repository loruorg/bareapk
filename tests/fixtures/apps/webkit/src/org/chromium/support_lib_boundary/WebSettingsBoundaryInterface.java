package org.chromium.support_lib_boundary;

/** Between a web view and the library {@code androidx.webkit}. It has only what the test needs. */
public interface WebSettingsBoundaryInterface {
    void setForceDarkBehavior(int behavior);

    int getForceDarkBehavior();

    boolean isAlgorithmicDarkeningAllowed();
}
