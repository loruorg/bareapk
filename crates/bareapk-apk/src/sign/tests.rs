//! `fixtures` has one small archive for each kind of signature, made with the platform's own signing tool.

use super::*;

fn open(name: &str) -> Archive {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("src/sign/fixtures/{name}.zip"));
    Archive::open(path).unwrap()
}

fn scheme(name: &str, sdk: u32) -> SignatureScheme {
    verify(&open(name), sdk).unwrap_or_else(|e| panic!("{name} on {sdk}: {e}")).scheme
}

#[test]
fn each_platform_uses_the_newest_scheme_that_it_knows() {
    use SignatureScheme::{V1, V2, V3, V31};
    for (name, expected) in [
        ("v1-rsa", [V1, V1, V1, V1]),
        ("v1-ec", [V1, V1, V1, V1]),
        ("v1-dsa", [V1, V1, V1, V1]),
        ("v2-ec384", [V1, V2, V2, V2]),
        ("v2-dsa", [V1, V2, V2, V2]),
        ("v2-two", [V1, V2, V2, V2]),
        ("v3-ec521", [V1, V2, V3, V3]),
        ("v3-verity", [V1, V2, V3, V3]),
        ("v3-rsa4096", [V1, V2, V3, V3]),
        ("v3-rotated", [V1, V2, V3, V3]),
        ("v31-rotated", [V1, V2, V3, V31]),
    ] {
        assert_eq!([21, 26, 30, 34].map(|sdk| scheme(name, sdk)), expected, "{name}");
    }
}

#[test]
fn signers_and_older_keys() {
    let first = |name: &str, sdk| verify(&open(name), sdk).unwrap().signers[0][0].clone();
    let (old, new) = (first("v1-rsa", 34), first("v1-ec", 34));
    assert_eq!(first("v31-rotated", 30), old);
    assert_eq!(first("v31-rotated", 34), new);
    assert_eq!(first("v3-rotated", 34), new);
    assert_eq!(verify(&open("v3-rotated"), 34).unwrap().lineage, [old.clone(), new.clone()]);
    let two = verify(&open("v2-two"), 34).unwrap().signers;
    assert_eq!(two.iter().map(|s| s[0].clone()).collect::<Vec<_>>(), [old, new]);
}

#[test]
fn a_new_key_may_follow_an_old_one() {
    let of = |name: &str| verify(&open(name), 34).unwrap();
    let (old, new, rotated, two) = (of("v1-rsa"), of("v1-ec"), of("v3-rotated"), of("v2-two"));
    assert!(old.is_same(&old) && rotated.is_same(&new) && !old.is_same(&new) && !two.is_same(&old));
    assert!(rotated.may_replace(&old) && rotated.may_replace(&new) && new.may_replace(&rotated));
    assert!(!old.may_replace(&rotated) && !new.may_replace(&old) && !old.may_replace(&two));
    assert_eq!(rotated.older().collect::<Vec<_>>(), old.present().collect::<Vec<_>>());
    assert_eq!((new.older().count(), rotated.present().count(), two.present().count()), (0, 1, 2));
    let print = fingerprint(old.present().next().unwrap());
    assert!(print.len() == 64 && print.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')), "{print}");
    assert_eq!(&fingerprint(b"")[..16], "e3b0c44298fc1c14");
}

#[test]
fn all_apks_come_from_one_maker() {
    let (rsa, ec, rotated) = (open("v1-rsa"), open("v1-ec"), open("v3-rotated"));
    assert_eq!(verify_all([&rotated, &ec], 34).unwrap().lineage.len(), 2);
    assert!(verify_all([&ec, &rsa], 34).unwrap_err().to_string().contains("other signers"));
    assert!(verify_all([], 34).is_err());
}

#[test]
fn a_changed_file_is_refused() {
    for name in ["v1-rsa", "v2-ec384", "v3-ec521", "v3-verity", "v31-rotated"] {
        let good = open(name);
        let at = good.content_at(&good.find("dir/b.bin").unwrap()).unwrap() as usize;
        let mut data = good.data().to_vec();
        data[at + 7] ^= 1;
        let changed = Archive::new(data.into()).unwrap();
        let error = verify(&changed, 34).unwrap_err().to_string();
        assert!(error.contains("changed after it was signed"), "{name}: {error}");
        // Without a look at the contents, the signature itself is still good.
        signers(&changed, 34).unwrap();
    }
}

#[test]
fn a_removed_scheme_is_noticed() {
    // Without its magic, the block is not found, and the older signature says that it must be there.
    let good = open("v3-ec521");
    let mut data = good.data().to_vec();
    data[good.directory_at() as usize - 1] ^= 1;
    let stripped = Archive::new(data.into()).unwrap();
    assert!(verify(&stripped, 34).unwrap_err().to_string().contains("newer signature"));
    assert_eq!(verify(&stripped, 21).unwrap().scheme, SignatureScheme::V1);
}

#[test]
fn damaged_archives_give_errors_only() {
    for name in ["v1-dsa", "v2-two", "v3-rotated"] {
        let good = open(name).data().to_vec();
        for at in (0..good.len()).step_by(37) {
            let mut data = good.clone();
            data[at] = data[at].wrapping_add(at as u8 | 1);
            if let Ok(archive) = Archive::new(data.into()) {
                let _ = signers(&archive, 34);
            }
        }
    }
}
