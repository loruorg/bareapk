//! The cipher suites of the TLS engine, with the names that Java and OpenSSL have for them.

use rustls::{CipherSuite, SupportedCipherSuite};

pub(super) struct Suite {
    pub id: CipherSuite,
    pub name: &'static str,
    openssl: &'static str,
    /// The name of the key exchange, which has the type of the server's key in it.
    pub exchange: &'static str,
}

const fn suite(id: CipherSuite, name: &'static str, openssl: &'static str, exchange: &'static str) -> Suite {
    Suite { id, name, openssl, exchange }
}

/// In the order of preference.
pub(super) const SUITES: [Suite; 9] = [
    suite(
        CipherSuite::TLS13_AES_128_GCM_SHA256,
        "TLS_AES_128_GCM_SHA256",
        "TLS_AES_128_GCM_SHA256",
        "GENERIC",
    ),
    suite(
        CipherSuite::TLS13_AES_256_GCM_SHA384,
        "TLS_AES_256_GCM_SHA384",
        "TLS_AES_256_GCM_SHA384",
        "GENERIC",
    ),
    suite(
        CipherSuite::TLS13_CHACHA20_POLY1305_SHA256,
        "TLS_CHACHA20_POLY1305_SHA256",
        "TLS_CHACHA20_POLY1305_SHA256",
        "GENERIC",
    ),
    suite(
        CipherSuite::TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256,
        "TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256",
        "ECDHE-ECDSA-AES128-GCM-SHA256",
        "ECDHE_ECDSA",
    ),
    suite(
        CipherSuite::TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384,
        "TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384",
        "ECDHE-ECDSA-AES256-GCM-SHA384",
        "ECDHE_ECDSA",
    ),
    suite(
        CipherSuite::TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256,
        "TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256",
        "ECDHE-ECDSA-CHACHA20-POLY1305",
        "ECDHE_ECDSA",
    ),
    suite(
        CipherSuite::TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256,
        "TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256",
        "ECDHE-RSA-AES128-GCM-SHA256",
        "ECDHE_RSA",
    ),
    suite(
        CipherSuite::TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384,
        "TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384",
        "ECDHE-RSA-AES256-GCM-SHA384",
        "ECDHE_RSA",
    ),
    suite(
        CipherSuite::TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256,
        "TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256",
        "ECDHE-RSA-CHACHA20-POLY1305",
        "ECDHE_RSA",
    ),
];

/// Suites that the engine does not have, because they are weak: no forward secrecy, or CBC. Java code refuses to work
/// when a name of its default list is unknown, so it gets the names. A handshake passes over them.
const NAMES_ONLY: [(&str, &str); 14] = [
    ("TLS_ECDHE_ECDSA_WITH_AES_128_CBC_SHA", "ECDHE-ECDSA-AES128-SHA"),
    ("TLS_ECDHE_ECDSA_WITH_AES_256_CBC_SHA", "ECDHE-ECDSA-AES256-SHA"),
    ("TLS_ECDHE_RSA_WITH_AES_128_CBC_SHA", "ECDHE-RSA-AES128-SHA"),
    ("TLS_ECDHE_RSA_WITH_AES_256_CBC_SHA", "ECDHE-RSA-AES256-SHA"),
    ("TLS_RSA_WITH_AES_128_GCM_SHA256", "AES128-GCM-SHA256"),
    ("TLS_RSA_WITH_AES_256_GCM_SHA384", "AES256-GCM-SHA384"),
    ("TLS_RSA_WITH_AES_128_CBC_SHA", "AES128-SHA"),
    ("TLS_RSA_WITH_AES_256_CBC_SHA", "AES256-SHA"),
    ("TLS_RSA_WITH_3DES_EDE_CBC_SHA", "DES-CBC3-SHA"),
    ("TLS_ECDHE_PSK_WITH_CHACHA20_POLY1305_SHA256", "ECDHE-PSK-CHACHA20-POLY1305"),
    ("TLS_ECDHE_PSK_WITH_AES_128_CBC_SHA", "ECDHE-PSK-AES128-CBC-SHA"),
    ("TLS_ECDHE_PSK_WITH_AES_256_CBC_SHA", "ECDHE-PSK-AES256-CBC-SHA"),
    ("TLS_PSK_WITH_AES_128_CBC_SHA", "PSK-AES128-CBC-SHA"),
    ("TLS_PSK_WITH_AES_256_CBC_SHA", "PSK-AES256-CBC-SHA"),
];

impl Suite {
    fn is_v13(&self) -> bool {
        self.exchange == "GENERIC"
    }
}

/// Pairs of the name in the RFC and the name in OpenSSL. The suites of TLS 1.3 are not part of it, because they
/// cannot be switched off.
pub(super) fn names() -> Vec<&'static str> {
    let ours = SUITES.iter().filter(|s| !s.is_v13()).map(|s| (s.name, s.openssl));
    ours.chain(NAMES_ONLY).flat_map(|(name, openssl)| [name, openssl]).collect()
}

pub(super) fn find(id: CipherSuite) -> Option<&'static Suite> {
    SUITES.iter().find(|s| s.id == id)
}

/// The suites for a list of names in the order of the list, after those of TLS 1.3.
pub(super) fn chosen(names: &[String]) -> Vec<CipherSuite> {
    let wanted = |n: &String| SUITES.iter().find(|s| !s.is_v13() && (s.name == n || s.openssl == n));
    let mut out: Vec<CipherSuite> = SUITES.iter().filter(|s| s.is_v13()).map(|s| s.id).collect();
    names.iter().filter_map(wanted).for_each(|s| out.push(s.id));
    out
}

/// The implementations of the suites, in the same order.
pub(super) fn implementations(ids: &[CipherSuite]) -> Vec<SupportedCipherSuite> {
    let all = rustls_rustcrypto::provider().cipher_suites;
    ids.iter().filter_map(|id| all.iter().find(|s| s.suite() == *id).copied()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_suite_has_an_implementation() {
        let ids: Vec<CipherSuite> = SUITES.iter().map(|s| s.id).collect();
        assert_eq!(implementations(&ids).len(), SUITES.len());
        assert_eq!(names().len(), 2 * (6 + NAMES_ONLY.len()));
        let wanted = ["TLS_RSA_WITH_AES_128_CBC_SHA", "ECDHE-RSA-AES128-GCM-SHA256"].map(String::from);
        let chosen = chosen(&wanted);
        assert_eq!((chosen.len(), chosen[3]), (4, CipherSuite::TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256));
    }
}
