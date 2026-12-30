//! What `NativeCrypto` asks for when its class starts, which is before any app code runs.

use bareapk_vm::{Env, Ref, Registry, Thrown};

use crate::raw::nothing;

/// The suites of TLS 1.2 with the names of the standard and the names of the library.
const SUITES: [(&str, &str); 17] = [
    ("TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256", "ECDHE-ECDSA-AES128-GCM-SHA256"),
    ("TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256", "ECDHE-RSA-AES128-GCM-SHA256"),
    ("TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384", "ECDHE-ECDSA-AES256-GCM-SHA384"),
    ("TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384", "ECDHE-RSA-AES256-GCM-SHA384"),
    ("TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256", "ECDHE-ECDSA-CHACHA20-POLY1305"),
    ("TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256", "ECDHE-RSA-CHACHA20-POLY1305"),
    ("TLS_ECDHE_PSK_WITH_CHACHA20_POLY1305_SHA256", "ECDHE-PSK-CHACHA20-POLY1305"),
    ("TLS_ECDHE_ECDSA_WITH_AES_128_CBC_SHA", "ECDHE-ECDSA-AES128-SHA"),
    ("TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA", "ECDHE-RSA-AES128-SHA"),
    ("TLS_ECDHE_PSK_WITH_AES_128_CBC_SHA", "ECDHE-PSK-AES128-CBC-SHA"),
    ("TLS_ECDHE_ECDSA_WITH_AES_256_CBC_SHA", "ECDHE-ECDSA-AES256-SHA"),
    ("TLS_ECDHE_RSA_WITH_AES_256_CBC_SHA", "ECDHE-RSA-AES256-SHA"),
    ("TLS_ECDHE_PSK_WITH_AES_256_CBC_SHA", "ECDHE-PSK-AES256-CBC-SHA"),
    ("TLS_RSA_WITH_AES_128_GCM_SHA256", "AES128-GCM-SHA256"),
    ("TLS_RSA_WITH_AES_256_GCM_SHA384", "AES256-GCM-SHA384"),
    ("TLS_RSA_WITH_AES_128_CBC_SHA", "AES128-SHA"),
    ("TLS_RSA_WITH_AES_256_CBC_SHA", "AES256-SHA"),
];

/// Pairs of names, one after the other. The platform asks for all suites only.
fn cipher_names(env: &Env, _which: String) -> Result<Ref, Thrown> {
    let names: Vec<&str> = SUITES.iter().flat_map(|(standard, library)| [*standard, *library]).collect();
    env.new_string_array(&names)
}

/// Decides only which suite comes first.
fn has_fast_aes(_: &Env) -> i32 {
    1
}

pub(super) fn register(reg: &mut Registry) {
    const CLASS: &str = "com/android/org/conscrypt/NativeCrypto";
    // The library behind this class needs no preparation in Rust.
    nothing(reg, CLASS, &[("clinit", "()V")]);
    reg.class(CLASS)
        .method("get_cipher_names", "(Ljava/lang/String;)[Ljava/lang/String;", cipher_names)
        .method("EVP_has_aes_hardware", "()I", has_fast_aes);
}
