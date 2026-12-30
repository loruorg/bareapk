//! The certificate that a key pair of the keystore has from the start. The key signs it itself.

use bareapk_vm::{Env, Ref, Thrown};

use super::keys::{self, CURVE_25519, EC};
use super::parameters::{Parameter, Parameters, tag};
use super::{bytes, new_bytes};

const SEQUENCE: u8 = 0x30;
const SET: u8 = 0x31;
const INTEGER: u8 = 0x02;
const BIT_STRING: u8 = 0x03;
const OCTET_STRING: u8 = 0x04;
const NULL: [u8; 2] = [0x05, 0];
const OBJECT: u8 = 0x06;
const UTF8: u8 = 0x0c;
const UTC_TIME: u8 = 0x17;
const TIME: u8 = 0x18;

/// `sha256WithRSAEncryption`, `ecdsa-with-SHA256`, `commonName` and `keyUsage`.
const RSA_SHA256: [u8; 9] = [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b];
const ECDSA_SHA256: [u8; 8] = [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
const COMMON_NAME: [u8; 3] = [0x55, 0x04, 0x03];
const KEY_USAGE: [u8; 3] = [0x55, 0x1d, 0x0f];

/// The end of a certificate without a date: 2048-01-01.
const DEFAULT_END_MS: i64 = 2_461_449_600_000;

fn element(kind: u8, parts: &[&[u8]]) -> Vec<u8> {
    let len: usize = parts.iter().map(|p| p.len()).sum();
    let mut out = vec![kind];
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let digits = len.to_be_bytes();
        let digits = &digits[digits.iter().take_while(|b| **b == 0).count()..];
        out.push(0x80 | digits.len() as u8);
        out.extend_from_slice(digits);
    }
    parts.iter().for_each(|p| out.extend_from_slice(p));
    out
}

/// Year, month and day of a number of days since 1970, in the calendar of today.
fn date(days: i64) -> (i64, i64, i64) {
    // Counts from 1 March of the year 0, so that a leap day is the last day of its year.
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let of_era = days.rem_euclid(146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let shifted = (5 * of_year + 2) / 153;
    let day = of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    (year + era * 400 + i64::from(month <= 2), month, day)
}

fn time(ms: i64) -> Vec<u8> {
    let seconds = ms.div_euclid(1000);
    let (year, month, day) = date(seconds.div_euclid(86_400));
    let rest = seconds.rem_euclid(86_400);
    let tail = format!("{month:02}{day:02}{:02}{:02}{:02}Z", rest / 3600, rest / 60 % 60, rest % 60);
    // The short form has two digits for the years 1950 to 2049.
    if (1950..2050).contains(&year) {
        element(UTC_TIME, &[format!("{:02}{tail}", year % 100).as_bytes()])
    } else {
        element(TIME, &[format!("{:04}{tail}", year.clamp(0, 9999)).as_bytes()])
    }
}

fn unsigned(parameters: &[Parameter]) -> Vec<u8> {
    match parameters.bytes(tag::CERTIFICATE_SERIAL) {
        Some(serial) if !serial.is_empty() => element(INTEGER, &[serial]),
        _ => element(INTEGER, &[&[1]]),
    }
}

/// Makes a certificate for the public half of a pair, which has the form `SubjectPublicKeyInfo`.
pub(super) fn make(
    env: &Env,
    parameters: &[Parameter],
    public: &[u8],
    private: Ref,
) -> Result<Vec<u8>, Thrown> {
    let is_ec = parameters.int(tag::ALGORITHM) == Some(EC);
    let (algorithm, name) = if is_ec {
        (element(SEQUENCE, &[&element(OBJECT, &[&ECDSA_SHA256])]), "SHA256withECDSA")
    } else {
        (element(SEQUENCE, &[&element(OBJECT, &[&RSA_SHA256]), &NULL]), "SHA256withRSA")
    };
    let body = body(parameters, public, &algorithm);
    // Curve25519 for key agreement cannot sign, so the certificate says only which key it is.
    let signature = if parameters.int(tag::EC_CURVE) == Some(CURVE_25519) {
        Vec::new()
    } else {
        let signer = keys::instance(env, "java/security/Signature", name)?;
        env.call::<()>(signer, "initSign", "(Ljava/security/PrivateKey;)V", (private,))?;
        env.call::<()>(signer, "update", "([B)V", (new_bytes(env, Some(&body))?,))?;
        bytes(env, env.call(signer, "sign", "()[B", ())?)?.unwrap_or_default()
    };
    Ok(element(SEQUENCE, &[&body, &algorithm, &element(BIT_STRING, &[&[0], &signature])]))
}

fn body(parameters: &[Parameter], public: &[u8], algorithm: &[u8]) -> Vec<u8> {
    let subject = parameters.bytes(tag::CERTIFICATE_SUBJECT).map(<[u8]>::to_vec).unwrap_or_else(|| {
        let name = element(SEQUENCE, &[&element(OBJECT, &[&COMMON_NAME]), &element(UTF8, &[b"fake"])]);
        element(SEQUENCE, &[&element(SET, &[&name])])
    });
    let from = parameters.long(tag::CERTIFICATE_NOT_BEFORE).unwrap_or(0);
    let to = parameters.long(tag::CERTIFICATE_NOT_AFTER).unwrap_or(DEFAULT_END_MS);
    // Bit 0 of the usage is for signatures, bit 2 for encryption of keys.
    let usage = element(OCTET_STRING, &[&element(BIT_STRING, &[&[5, 0xa0]])]);
    let usage = element(SEQUENCE, &[&element(OBJECT, &[&KEY_USAGE]), &usage]);
    element(
        SEQUENCE,
        &[
            // Version 3.
            &element(0xa0, &[&element(INTEGER, &[&[2]])]),
            &unsigned(parameters),
            algorithm,
            &subject,
            &element(SEQUENCE, &[&time(from), &time(to)]),
            &subject,
            public,
            &element(0xa3, &[&element(SEQUENCE, &[&usage])]),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_times() {
        assert_eq!(time(0), *b"\x17\x0d700101000000Z");
        assert_eq!(time(951_782_399_000), *b"\x17\x0d000228235959Z");
        assert_eq!(time(951_782_400_000), *b"\x17\x0d000229000000Z");
        assert_eq!(time(DEFAULT_END_MS), *b"\x17\x0d480101000000Z");
        assert_eq!(time(4_102_444_800_000), *b"\x18\x0f21000101000000Z");
        assert_eq!(time(-1000), *b"\x17\x0d691231235959Z");
    }

    #[test]
    fn writes_long_elements() {
        assert_eq!(element(OCTET_STRING, &[&[1], &[2, 3]]), [4, 3, 1, 2, 3]);
        assert_eq!(element(OCTET_STRING, &[&[0; 0x80]])[..3], [4, 0x81, 0x80]);
        assert_eq!(element(OCTET_STRING, &[&[0; 0x1234]])[..4], [4, 0x82, 0x12, 0x34]);
    }
}
