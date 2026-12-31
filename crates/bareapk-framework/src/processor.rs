//! The processor types that the device of a session names.

use bareapk_vm::{Env, Ref, Thrown};

use crate::session::Session;

const BUILD: &str = "android/os/Build";

/// True for a type with addresses of 64 bits. All of them have the number in their name, and no other type has it.
pub(crate) fn is_wide(abi: &str) -> bool {
    abi.contains("64")
}

/// The types of the device in their order, but the one of the app first. A phone that has the app is of this type, and some
/// apps look for their libraries under the first one. An app of 32 bits sees the 64-bit types of its phone before its own.
pub(crate) fn own_first(abis: &[String], own: Option<&str>) -> Vec<String> {
    let mut abis = abis.to_vec();
    if let Some(at) = abis.iter().position(|abi| Some(abi.as_str()) == own)
        && is_wide(&abis[at])
    {
        abis[..=at].rotate_right(1);
    }
    abis
}

/// Tells `android.os.Build` the same. The start image has it with the order of the device.
pub(crate) fn name_own_first(env: &Env, session: &Session) -> Result<(), Thrown> {
    let own = session.app.abi.as_deref();
    let read = |name| -> Result<Vec<String>, Thrown> {
        env.elements::<Ref>(env.static_field(BUILD, name)?)?.iter().map(|abi| env.string(abi)).collect()
    };
    let all = read("SUPPORTED_ABIS")?;
    if own_first(&all, own) == all {
        return Ok(());
    }
    let wide = own_first(&read("SUPPORTED_64_BIT_ABIS")?, own);
    env.set_static_field(BUILD, "SUPPORTED_ABIS", env.new_string_array(&own_first(&all, own))?)?;
    env.set_static_field(BUILD, "SUPPORTED_64_BIT_ABIS", env.new_string_array(&wide)?)?;
    for (at, name) in ["CPU_ABI", "CPU_ABI2"].into_iter().enumerate() {
        let text = env.new_string(wide.get(at).map_or("", String::as_str))?;
        env.set_static_field(BUILD, name, text)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::own_first;

    #[test]
    fn the_type_of_the_app_is_first() {
        let device = ["x86_64", "arm64-v8a", "armeabi-v7a"].map(String::from);
        assert_eq!(own_first(&device, Some("arm64-v8a")), ["arm64-v8a", "x86_64", "armeabi-v7a"]);
        for own in [None, Some("x86_64"), Some("armeabi-v7a"), Some("mips")] {
            assert_eq!(own_first(&device, own), device);
        }
    }
}
