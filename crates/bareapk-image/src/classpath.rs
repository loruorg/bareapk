//! The boot class path: which JAR files the platform loads first, and in which order.

use crate::proto::{Value, fields};
use crate::{Error, Result};

const WHAT: &str = "class path list";

/// Reads `etc/classpaths/bootclasspath.pb`. Leaves out JARs for other API levels.
pub(crate) fn read_fragment(data: &[u8], api: u32) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for (_, value) in fields(WHAT, data)?.into_iter().filter(|(n, _)| *n == 1) {
        let Value::Bytes(jar) = value else { return Err(Error::malformed(WHAT, "a JAR is a number")) };
        let (mut path, mut list, mut wanted) = (String::new(), 0, true);
        for (n, value) in fields(WHAT, jar)? {
            match (n, value) {
                (1, Value::Bytes(v)) => path = String::from_utf8_lossy(v).into_owned(),
                (2, Value::Number(v)) => list = v,
                // A limit is a number, or the code name of a release in development, which no package has.
                (3, Value::Bytes(v)) => wanted &= number(v).is_none_or(|least| least <= api),
                (4, Value::Bytes(v)) => wanted &= number(v).is_none_or(|most| most >= api),
                _ => {}
            }
        }
        // 1 is BOOTCLASSPATH. The others are for `system_server` and for dex2oat.
        if list == 1 && wanted {
            out.push(path);
        }
    }
    Ok(out)
}

fn number(text: &[u8]) -> Option<u32> {
    std::str::from_utf8(text).ok()?.parse().ok()
}

/// Reads the variable from `init.environ.rc`, where Android 11 has it.
pub(crate) fn read_environment(text: &str) -> Option<Vec<String>> {
    text.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        (words.next() == Some("export") && words.next() == Some("BOOTCLASSPATH"))
            .then(|| words.next().unwrap_or_default().split(':').map(str::to_owned).collect())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jar(path: &str, list: u8, limits: &[(u8, &str)]) -> Vec<u8> {
        let mut jar = vec![0x0a, path.len() as u8];
        jar.extend(path.as_bytes());
        jar.extend([0x10, list]);
        for (field, text) in limits {
            jar.extend([field << 3 | 2, text.len() as u8]);
            jar.extend(text.as_bytes());
        }
        [vec![0x0a, jar.len() as u8], jar].concat()
    }

    #[test]
    fn keeps_the_boot_list_of_this_level() {
        let data = [
            jar("/apex/a/javalib/a.jar", 1, &[]),
            jar("/system/framework/services.jar", 2, &[]),
            jar("/apex/a/javalib/new.jar", 1, &[(3, "35")]),
            jar("/apex/a/javalib/old.jar", 1, &[(4, "33")]),
            jar("/apex/a/javalib/fits.jar", 1, &[(3, "34"), (4, "34")]),
        ]
        .concat();
        assert_eq!(read_fragment(&data, 34).unwrap(), ["/apex/a/javalib/a.jar", "/apex/a/javalib/fits.jar"]);
    }

    #[test]
    fn reads_the_variable() {
        let text = "on early-init\n    export ANDROID_ROOT /system\n    export BOOTCLASSPATH /a.jar:/b.jar\n";
        assert_eq!(read_environment(text).unwrap(), ["/a.jar", "/b.jar"]);
        assert_eq!(read_environment("export DEX2OATBOOTCLASSPATH /a.jar"), None);
    }
}
