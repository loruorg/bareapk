//! Which servers a page may trust: those that the platform and the network rules of the app trust, as for the rest of the app.

use bareapk_vm::{Env, Ref, Thrown};

/// The certificates of a server as a `Collection` of `X509Certificate`.
fn certificates(env: &Env, chain: &[Vec<u8>]) -> Result<Ref, Thrown> {
    let bytes: Vec<i8> = chain.concat().iter().map(|b| *b as i8).collect();
    let stream = env.new_object("java/io/ByteArrayInputStream", "([B)V", (env.new_array_from(&bytes)?,))?;
    let text = "(Ljava/lang/String;)Ljava/security/cert/CertificateFactory;";
    let kind = env.new_string("X.509")?;
    let factory: Ref =
        env.call_static("java/security/cert/CertificateFactory", "getInstance", text, (kind,))?;
    let text = "(Ljava/io/InputStream;)Ljava/util/Collection;";
    env.call(factory, "generateCertificates", text, (stream,))
}

/// `SslCertificate` of the server itself.
pub(super) fn certificate(env: &Env, chain: &[Vec<u8>]) -> Result<Ref, Thrown> {
    let first: Ref = env.call(certificates(env, chain)?, "iterator", "()Ljava/util/Iterator;", ())?;
    let first: Ref = env.call(first, "next", "()Ljava/lang/Object;", ())?;
    env.new_object("android/net/http/SslCertificate", "(Ljava/security/cert/X509Certificate;)V", (first,))
}

/// The name of the server in an address, without its port.
fn host(url: &str) -> String {
    let origin = bareapk_web::url::origin(url);
    let place = origin.split_once("://").map_or("", |(_, place)| place);
    let port = place.rfind(':').filter(|at| !place[*at..].contains(']'));
    port.map_or(place, |at| &place[..at]).to_owned()
}

fn check(env: &Env, url: &str, chain: &[Vec<u8>]) -> Result<(), Thrown> {
    let text = "(Ljava/lang/String;)Ljavax/net/ssl/TrustManagerFactory;";
    let kind = env.new_string("PKIX")?;
    let factory: Ref = env.call_static("javax/net/ssl/TrustManagerFactory", "getInstance", text, (kind,))?;
    env.call::<()>(factory, "init", "(Ljava/security/KeyStore;)V", (Ref::NULL,))?;
    let managers: Ref = env.call(factory, "getTrustManagers", "()[Ljavax/net/ssl/TrustManager;", ())?;
    let Some(manager) = env.read_array::<Ref>(managers)?.first().copied() else {
        return Err(env.throw("java/lang/IllegalStateException", "the platform has no trust manager"));
    };
    let text = "(Ljavax/net/ssl/X509TrustManager;)V";
    let manager = env.new_object("android/net/http/X509TrustManagerExtensions", text, (manager,))?;
    let text = "([Ljava/security/cert/X509Certificate;Ljava/lang/String;Ljava/lang/String;)Ljava/util/List;";
    let host = env.new_string(&host(url))?;
    // The way of the key exchange, which decides nothing here.
    let kind = env.new_string("GENERIC")?;
    let none = env.new_object_array(env.find_class("java/security/cert/X509Certificate")?, 0)?;
    let to_array = "([Ljava/lang/Object;)[Ljava/lang/Object;";
    let chain: Ref = env.call(certificates(env, chain)?, "toArray", to_array, (none,))?;
    env.call::<Ref>(manager, "checkServerTrusted", text, (chain, kind, host))?;
    Ok(())
}

/// If the app would trust the server.
pub(super) fn is_trusted(env: &Env, url: &str, chain: &[Vec<u8>]) -> bool {
    !chain.is_empty() && check(env, url, chain).map_err(|thrown| env.catch(thrown)).is_ok()
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_the_server_of_an_address() {
        assert_eq!(super::host("https://Example.org:8443/a:b"), "example.org");
        assert_eq!(super::host("https://user@example.org/"), "example.org");
        assert_eq!(super::host("https://[::1]:80/"), "[::1]");
        assert_eq!(super::host("https://[::1]"), "[::1]");
    }
}
