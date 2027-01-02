//! `pm`: the app as a package.

use bareapk_control::Request;

use super::order;
use crate::device::App;
use crate::io::Done;
use crate::run::Env;

pub(super) fn pm(env: &mut Env, arguments: &[String]) -> Done {
    let Some((command, rest)) = arguments.split_first() else {
        return env.fail(
            1,
            "Package manager (package) commands:\n  list, path, dump, grant, revoke, clear, install, uninstall, resolve-activity",
        );
    };
    let packages = env.device.packages();
    // Options with a value are left out with it.
    let mut words = Vec::new();
    let mut skip = false;
    for word in rest {
        if std::mem::take(&mut skip) {
            continue;
        }
        let has_value =
            ["--user", "--uid", "--installer-package-name", "--components"].contains(&word.as_str());
        // A list shows with it who has installed each package.
        if has_value || word == "-i" && command != "list" {
            skip = true;
        } else {
            words.push(word.as_str());
        }
    }
    let plain: Vec<&str> = words.iter().copied().filter(|w| !w.starts_with('-')).collect();
    let own = env.device.app();
    let named = plain.first().and_then(|name| packages.iter().find(|p| p.package == *name));
    let app = named.unwrap_or(&own);
    // What only tells about a package can do that for those too that are not really here.
    let others =
        || plain.first().and_then(|name| env.device.others().into_iter().find(|p| p.package == *name));
    let is_own = app.package == own.package && named.is_some();
    match command.as_str() {
        "list" => list(env, plain.first().copied().unwrap_or_default(), &words),
        "path" => {
            if plain.first() == Some(&"android") {
                env.print("package:/system/framework/framework-res.apk\n")?;
                return Ok(0);
            }
            let Some(app) = named.cloned().or_else(others) else { return Ok(1) };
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
            if named.is_none() {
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
            if !is_own {
                return match env.device.set_permission(&app.package, &name, granted) {
                    Ok(()) => Ok(0),
                    Err(error) => env.fail(255, format!("java.lang.IllegalArgumentException: {error}")),
                };
            }
            order(env, "pm", Request::SetPermission { permission: name, granted })
        }
        "reset-permissions" => {
            for (permission, _) in own.permissions.iter().filter(|(_, granted)| *granted) {
                order(env, "pm", Request::SetPermission { permission: permission.clone(), granted: false })?;
            }
            Ok(0)
        }
        "clear" => {
            if named.is_none() {
                return env.fail(1, "Failed");
            }
            match env.device.clear_data(&app.package) {
                Ok(()) => env.print("Success\n").map(|()| 0),
                Err(error) => env.fail(1, format!("Failed: {error}")),
            }
        }
        "resolve-activity" => {
            let brief = words.contains(&"--brief");
            let package = plain.last().copied().unwrap_or_default();
            let all = packages.iter().cloned().chain(env.device.others());
            let app = all.into_iter().find(|p| p.package == package);
            match app.as_ref().and_then(|app| app.main_activity.as_ref()) {
                Some(class) if brief => {
                    let short = class.strip_prefix(package).filter(|c| c.starts_with('.')).unwrap_or(class);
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
            let all = env.device.features();
            let mut names = all.iter().map(|f| f.split_once('=').map_or(f.as_str(), |(name, _)| name));
            let has = plain.first().is_some_and(|wanted| names.any(|name| name == *wanted));
            env.print(format!("{has}\n"))?;
            Ok(i32::from(!has))
        }
        "install" | "install-create" | "install-write" | "install-commit" | "install-abandon" => {
            super::install::run(env, command, rest)
        }
        "install-existing" if named.is_some() => {
            env.print(format!("Package {} installed for user: 0\n", app.package)).map(|()| 0)
        }
        "install-existing" => env.fail(1, "android.content.pm.PackageManager$NameNotFoundException"),
        // The session is the app, so it cannot go on without it.
        "uninstall" if is_own => {
            env.print("Failure [DELETE_FAILED_INTERNAL_ERROR: stop the session to remove its app]\n")?;
            Ok(1)
        }
        "uninstall" => {
            let name = plain.first().copied().unwrap_or_default();
            match env.device.uninstall(name) {
                Ok(()) => env.print("Success\n").map(|()| 0),
                Err(reason) => env.print(format!("Failure [{reason}]\n")).map(|()| 1),
            }
        }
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

/// Path of the first APK of a package.
fn base(app: &App) -> &str {
    app.apks.first().map_or("", String::as_str)
}

fn list(env: &Env, what: &str, words: &[&str]) -> Done {
    let app = env.device.app();
    let packages = env.device.packages();
    let has = |option: &str| words.contains(&option);
    let filter = words.iter().rfind(|w| !w.starts_with('-') && **w != what).copied().unwrap_or_default();
    let mut out = String::new();
    match what {
        "packages" | "package" => {
            // The package of the platform comes first.
            let platform = App {
                package: "android".into(),
                apks: vec!["/system/framework/framework-res.apk".into()],
                uid: 1000,
                version_code: 34,
                is_system: true,
                ..App::default()
            };
            let others = env.device.others();
            let all = std::iter::once(&platform).chain(&packages).chain(&others);
            let all =
                all.filter(|p| !has("-d") && !(has("-3") && p.is_system) && !(has("-s") && !p.is_system));
            for p in all.filter(|p| p.package.contains(filter)) {
                let mut line = String::from("package:");
                if has("-f") {
                    line += &format!("{}=", base(p));
                }
                line += &p.package;
                if has("--show-versioncode") {
                    line += &format!(" versionCode:{}", p.version_code);
                }
                if has("-i") {
                    line += &format!("  installer={}", p.installer.as_deref().unwrap_or("null"));
                }
                if has("-U") {
                    line += &format!(" uid:{}", p.uid);
                }
                out += &(line + "\n");
            }
        }
        "features" => out = env.device.features().iter().map(|f| format!("feature:{f}\n")).collect(),
        "users" => out = "Users:\n\tUserInfo{0:Owner:c13} running\n".into(),
        "permissions" => {
            out = app.permissions.iter().map(|(name, _)| format!("permission:{name}\n")).collect();
        }
        "instrumentation" => {
            for p in &packages {
                for (class, target) in p.tests.iter().filter(|(_, t)| filter.is_empty() || t == filter) {
                    out += &format!("instrumentation:{}/{class} (target={target})\n", p.package);
                }
            }
        }
        "libraries" | "permission-groups" => {}
        other => return env.fail(1, format!("Error: unknown list type '{other}'")),
    }
    env.print(out)?;
    Ok(0)
}
