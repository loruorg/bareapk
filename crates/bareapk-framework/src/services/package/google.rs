//! What apps ask of Google that is not here. Nothing answers in its place: the app hears that a package is not installed, as on
//! a phone without it. The host hears why a part of the app may not work, before a person loses time with it.

use bareapk_control::Need;
use bareapk_vm::Env;

use crate::session::session;

const SERVICES: &str = "com.google.android.gms";
const STORE: &str = "com.android.vending";

/// The library for Play Integrity and the older one for SafetyNet have these texts, also when a tool has changed the names of their
/// classes.
const CHECKS: [&str; 2] = [
    "com.google.android.play.core.integrityservice.BIND_INTEGRITY_SERVICE",
    "com.google.android.gms.safetynet.service.START",
];

/// Hears that an app looks for a package that is not installed.
pub(super) fn looked_for(env: &Env, package: &str) {
    if ![SERVICES, STORE].contains(&package) {
        return;
    }
    let session = session(env);
    // Both libraries look for one of the two packages first, and give up when it is not there. Many apps have neither.
    if CHECKS.iter().any(|text| env.vm().app_has_text(text)) {
        session.needs(
            Need::PlayIntegrity,
            "This app can ask Google if it runs on a certified phone. BareAPK is not one, so the app may refuse to work or to sign \
             you in.",
        );
    }
    // An app that looks only for the store wants to know where it came from, or to open its page there.
    if package == SERVICES {
        session.needs(
            Need::GoogleServices,
            "This app looks for the services of Google, which BareAPK does not have. Sign-in with Google, push messages and \
             Google maps do not work in it.",
        );
    }
}

/// Hears that an app wants a key with a proof that it is in the hardware of a phone.
pub(crate) fn wants_proof(env: &Env) {
    session(env).needs(
        Need::KeyAttestation,
        "This app wants a proof that its keys are in the hardware of a phone. BareAPK has no such hardware, so the app may refuse \
         to work or to sign you in.",
    );
}
