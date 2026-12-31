//! Authorities that somebody has added to a platform folder. The rest of the app trusts them because they are in `cacerts`,
//! and the browser, which has a list of its own, learns them from here.

use std::path::Path;

use bareapk_vm::{Env, Ref, Thrown};

/// Folder with one certificate in each file.
const ADDED: &str = "etc/security/cacerts-added";

/// `SubjectPublicKeyInfo` of the public key in a certificate.
fn public_key(env: &Env, certificate: &[u8]) -> Result<Vec<u8>, Thrown> {
    let bytes: Vec<i8> = certificate.iter().map(|b| *b as i8).collect();
    let stream = env.new_object("java/io/ByteArrayInputStream", "([B)V", (env.new_array_from(&bytes)?,))?;
    let class = "java/security/cert/CertificateFactory";
    let text = "(Ljava/lang/String;)Ljava/security/cert/CertificateFactory;";
    let factory: Ref = env.call_static(class, "getInstance", text, (env.new_string("X.509")?,))?;
    let text = "(Ljava/io/InputStream;)Ljava/security/cert/Certificate;";
    let certificate: Ref = env.call(factory, "generateCertificate", text, (stream,))?;
    let key: Ref = env.call(certificate, "getPublicKey", "()Ljava/security/PublicKey;", ())?;
    let bytes: Ref = env.call(key, "getEncoded", "()[B", ())?;
    Ok(env.read_array::<i8>(bytes)?.into_iter().map(|b| b as u8).collect())
}

/// The public keys of the added authorities. A file that is no certificate is left out.
pub(super) fn authorities(env: &Env, image: &Path) -> Vec<Vec<u8>> {
    let certificates: Vec<_> = env.blocking(|| {
        let files = std::fs::read_dir(image.join(ADDED)).into_iter().flatten().flatten();
        files.filter_map(|file| std::fs::read(file.path()).ok()).collect()
    });
    certificates.into_iter().filter_map(|bytes| env.ignore(public_key(env, &bytes))).collect()
}
