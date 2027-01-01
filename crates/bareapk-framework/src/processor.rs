//! The processor types that the device of a session names.

use bareapk_vm::{Env, Ref, Thrown};

use crate::session::Session;

const BUILD: &str = "android/os/Build";

/// True for a type with addresses of 64 bits. All of them have the number in their name, and no other type has it.
pub(crate) fn is_wide(abi: &str) -> bool {
    abi.contains("64")
}

/// The types of the device that are related to the one of the app, in their order. A phone is of one family, and libraries choose
/// from this list: some take an Arm type whenever they see one, and some games take a PC processor for an emulator. Without
/// machine code an app sees all of them.
pub(crate) fn family(abis: &[String], own: Option<&str>) -> Vec<String> {
    let is_intel = |abi: &str| abi.starts_with("x86");
    abis.iter().filter(|abi| own.is_none_or(|own| is_intel(own) == is_intel(abi))).cloned().collect()
}

/// The properties with the types of the device for an app of this type.
pub(crate) fn properties(abis: &[String], own: Option<&str>) -> [(&'static str, String); 4] {
    let abis = family(abis, own);
    let list = |wide: Option<bool>| {
        let abis = abis.iter().map(String::as_str);
        let mut names: Vec<_> = abis.filter(|abi| wide.is_none_or(|w| w == is_wide(abi))).collect();
        // Every device with the newer 32-bit type also runs libraries for the older one.
        if names.contains(&"armeabi-v7a") {
            names.push("armeabi");
        }
        names.join(",")
    };
    [
        ("ro.product.cpu.abi", abis.first().cloned().unwrap_or_default()),
        ("ro.product.cpu.abilist", list(None)),
        ("ro.product.cpu.abilist64", list(Some(true))),
        ("ro.product.cpu.abilist32", list(Some(false))),
    ]
}

/// Tells `android.os.Build` the same. The start image has it with all types.
pub(crate) fn name_family(env: &Env, session: &Session) -> Result<(), Thrown> {
    let Some(own) = session.app.abi.as_deref() else { return Ok(()) };
    let all: Vec<String> = env
        .elements::<Ref>(env.static_field(BUILD, "SUPPORTED_ABIS")?)?
        .iter()
        .map(|abi| env.string(abi))
        .collect::<Result<_, _>>()?;
    let family = family(&all, Some(own));
    if family == all {
        return Ok(());
    }
    let (wide, narrow): (Vec<_>, Vec<_>) = family.iter().cloned().partition(|abi| is_wide(abi));
    let known =
        [("SUPPORTED_ABIS", &family), ("SUPPORTED_64_BIT_ABIS", &wide), ("SUPPORTED_32_BIT_ABIS", &narrow)];
    for (name, abis) in known {
        env.set_static_field(BUILD, name, env.new_string_array(abis)?)?;
    }
    let of_the_process = if is_wide(own) { wide } else { narrow };
    for (at, name) in ["CPU_ABI", "CPU_ABI2"].into_iter().enumerate() {
        let text = env.new_string(of_the_process.get(at).map_or("", String::as_str))?;
        env.set_static_field(BUILD, name, text)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::family;

    #[test]
    fn a_phone_is_of_one_family() {
        let device = ["x86_64", "arm64-v8a", "armeabi-v7a"].map(String::from);
        assert_eq!(family(&device, Some("arm64-v8a")), ["arm64-v8a", "armeabi-v7a"]);
        assert_eq!(family(&device, Some("armeabi")), ["arm64-v8a", "armeabi-v7a"]);
        assert_eq!(family(&device, Some("x86_64")), ["x86_64"]);
        assert_eq!(family(&device, None), device);
    }
}
