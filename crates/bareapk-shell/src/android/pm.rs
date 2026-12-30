//! `pm`: the app as a package.

use bareapk_control::Request;

use super::order;
use crate::io::Done;
use crate::run::Env;

pub(super) fn pm(env: &mut Env, arguments: &[String]) -> Done {
    let Some((command, rest)) = arguments.split_first() else {
        return env.fail(
            1,
            "Package manager (package) commands:\n  list, path, dump, grant, revoke, clear, install, resolve-activity",
        );
    };
    let app = env.device.app();
    // Options with a value are left out with it.
    let mut words = Vec::new();
    let mut skip = false;
    for word in rest {
        if std::mem::take(&mut skip) {
            continue;
        }
        if ["--user", "--uid", "-i", "--installer-package-name", "--components"].contains(&word.as_str()) {
            skip = true;
        } else {
            words.push(word.as_str());
        }
    }
    let plain: Vec<&str> = words.iter().copied().filter(|w| !w.starts_with('-')).collect();
    let is_own = plain.first().is_some_and(|p| *p == app.package);
    match command.as_str() {
        "list" => list(env, plain.first().copied().unwrap_or_default(), &words),
        "path" => {
            if plain.first() == Some(&"android") {
                env.print("package:/system/framework/framework-res.apk\n")?;
                return Ok(0);
            }
            if !is_own {
                return Ok(1);
            }
            env.print(app.apks.iter().map(|p| format!("package:{p}\n")).collect::<String>())?;
            Ok(0)
        }
        "dump" => {
            let name = plain.first().map(|p| (*p).to_owned()).unwrap_or_default();
            env.print(super::dumpsys::package(env, &name))?;
            Ok(0)
        }
        "grant" | "revoke" => {
            let granted = command == "grant";
            let Some(name) = plain.get(1).map(|n| (*n).to_owned()) else {
                return env.fail(1, "Error: no permission specified");
            };
            if !is_own {
                return env
                    .fail(255, format!("java.lang.IllegalArgumentException: Unknown package: {}", plain[0]));
            }
            if !app.permissions.iter().any(|(n, _)| *n == name) {
                return env.fail(
                    255,
                    format!(
                        "java.lang.SecurityException: Package {} has not requested permission {name}",
                        app.package
                    ),
                );
            }
            order(env, "pm", Request::SetPermission { permission: name, granted })
        }
        "reset-permissions" => {
            for (permission, _) in app.permissions.iter().filter(|(_, granted)| *granted) {
                order(env, "pm", Request::SetPermission { permission: permission.clone(), granted: false })?;
            }
            Ok(0)
        }
        "clear" => {
            if !is_own {
                return env.fail(1, "Failed");
            }
            match env.device.clear_data() {
                Ok(()) => env.print("Success\n").map(|()| 0),
                Err(error) => env.fail(1, format!("Failed: {error}")),
            }
        }
        "resolve-activity" => {
            let brief = words.contains(&"--brief");
            let package = plain.last().copied().unwrap_or_default();
            match app.main_activity.as_ref().filter(|_| package == app.package) {
                Some(class) if brief => {
                    let short = class.strip_prefix(&app.package).filter(|c| c.starts_with('.')).unwrap_or(class);
                    env.print(format!(
                        "priority=0 preferredOrder=0 match=0x108000 specificIndex=-1 isDefault=true\n{package}/{short}\n"
                    ))?;
                }
                Some(class) => env.print(format!(
                    "priority=0 preferredOrder=0 match=0x108000 specificIndex=-1 isDefault=true\nActivityInfo:\n  name={class}\n  packageName={package}\n"
                ))?,
                None => env.print("No activity found\n")?,
            }
            Ok(0)
        }
        "query-activities" | "query-services" | "query-receivers" => {
            let all = match command.as_str() {
                "query-activities" => &app.activities,
                "query-services" => &app.services,
                _ => &app.receivers,
            };
            env.print(all.iter().map(|c| format!("{}/{c}\n", app.package)).collect::<String>())?;
            Ok(0)
        }
        "get-max-users" => env.print("Maximum supported users: 1\n").map(|()| 0),
        "has-feature" => {
            let has = plain.first().is_some_and(|f| FEATURES.contains(f));
            env.print(format!("{has}\n"))?;
            Ok(i32::from(!has))
        }
        "install" | "install-create" | "install-write" | "install-commit" | "install-abandon" => {
            super::install::run(env, command, rest)
        }
        "install-existing" if is_own => {
            env.print(format!("Package {} installed for user: 0\n", app.package)).map(|()| 0)
        }
        "install-existing" => env.fail(1, "android.content.pm.PackageManager$NameNotFoundException"),
        // The session is the app, so it cannot go on without it.
        "uninstall" if is_own => {
            env.print("Failure [DELETE_FAILED_INTERNAL_ERROR: stop the session to remove its app]\n")?;
            Ok(1)
        }
        "uninstall" => env.print("Failure [not installed for 0]\n").map(|()| 1),
        "enable"
        | "disable"
        | "disable-user"
        | "default-state"
        | "hide"
        | "unhide"
        | "suspend"
        | "unsuspend"
        | "compile"
        | "trim-caches"
        | "set-installer"
        | "bg-dexopt-job"
        | "force-dex-opt"
        | "set-app-links"
        | "set-app-links-allowed"
        | "verify-app-links"
        | "set-user-restriction"
        | "art" => Ok(0),
        "get-install-location" => env.print("0[auto]\n").map(|()| 0),
        other => env.fail(255, format!("Unknown command: {other}")),
    }
}

const FEATURES: [&str; 5] = [
    "android.hardware.touchscreen",
    "android.hardware.touchscreen.multitouch",
    "android.hardware.wifi",
    "android.hardware.screen.portrait",
    "android.hardware.screen.landscape",
];

fn list(env: &Env, what: &str, words: &[&str]) -> Done {
    let app = env.device.app();
    let has = |option: &str| words.contains(&option);
    let filter = words.iter().rfind(|w| !w.starts_with('-') && **w != what).copied().unwrap_or_default();
    let mut out = String::new();
    match what {
        "packages" | "package" => {
            // The packages of the platform come first, unless only others are wanted.
            let system = [("android", "/system/framework/framework-res.apk", 1000, 34)];
            let own = app.apks.first().cloned().unwrap_or_default();
            let mut all: Vec<(&str, &str, u32, i64)> = Vec::new();
            if !has("-3") && !has("-d") {
                all.extend(system);
            }
            if !has("-s") && !has("-d") {
                all.push((&app.package, &own, app.uid, app.version_code));
            }
            for (name, path, uid, version) in all.into_iter().filter(|(name, ..)| name.contains(filter)) {
                let mut line = String::from("package:");
                if has("-f") {
                    line += &format!("{path}=");
                }
                line += name;
                if has("--show-versioncode") {
                    line += &format!(" versionCode:{version}");
                }
                if has("-i") {
                    line += "  installer=null";
                }
                if has("-U") {
                    line += &format!(" uid:{uid}");
                }
                out += &(line + "\n");
            }
        }
        "features" => out = FEATURES.iter().map(|f| format!("feature:{f}\n")).collect(),
        "users" => out = "Users:\n\tUserInfo{0:Owner:c13} running\n".into(),
        "permissions" => {
            out = app.permissions.iter().map(|(name, _)| format!("permission:{name}\n")).collect();
        }
        "libraries" | "permission-groups" | "instrumentation" => {}
        other => return env.fail(1, format!("Error: unknown list type '{other}'")),
    }
    env.print(out)?;
    Ok(0)
}
