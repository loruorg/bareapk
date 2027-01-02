//! What a session starts with: who the process is and which files it sees.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::errno::Result;
use crate::fs::host::{HostFolder, HostFs};
use crate::fs::memory::{BUILT, MemoryFs};
use crate::fs::native;
use crate::fs::{FileSystem, MountPoint};
use crate::given::Gone;
use crate::{Os, Uname};

/// User, groups and process number of the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub uid: u32,
    pub gid: u32,
    pub groups: Vec<u32>,
    pub pid: i32,
    pub ppid: i32,
}

impl Default for Identity {
    /// The first app of the first user, with the groups that every app has: internet, everybody and its cache.
    fn default() -> Identity {
        let uid = 10_100;
        let pid = 2000 + (bareapk_mem::process_id() % 28_000) as i32;
        Identity { uid, gid: uid, groups: vec![uid, 3003, 9997, uid + 10_000, uid + 40_000], pid, ppid: 512 }
    }
}

#[derive(Clone, Debug)]
pub enum MountSource {
    /// A folder or a file of the host.
    Host(HostFolder),
    /// An empty file system in memory.
    Memory { mode: u32, uid: u32, gid: u32 },
    /// Nothing, also when another mount has a file there.
    Nothing,
}

#[derive(Clone, Debug)]
pub struct Mount {
    /// Absolute guest path.
    pub at: String,
    pub source: MountSource,
}

impl Mount {
    pub fn host(at: impl Into<String>, folder: HostFolder) -> Mount {
        Mount { at: at.into(), source: MountSource::Host(folder) }
    }
}

/// Everything that [`Os::new`] needs. The default is an empty Android without an app, with a writable `/tmp` in memory.
#[derive(Clone, Debug)]
pub struct OsConfig {
    pub identity: Identity,
    /// Name in `/proc/self/cmdline`, which is the package of an app.
    pub process_name: String,
    pub mounts: Vec<Mount>,
    /// Folders in memory: path, permission bits, owner and group.
    pub folders: Vec<(String, u32, u32, u32)>,
    /// Symbolic links in memory: path and target.
    pub links: Vec<(String, String)>,
    /// Host folder for hidden temporary files.
    pub temp_dir: PathBuf,
    pub uname: Uname,
    /// What the phone says of its processor, its memory and its storage.
    pub hardware: Option<Arc<dyn crate::Hardware>>,
    pub clock: crate::PhoneClock,
    pub environment: Vec<(String, String)>,
    pub properties: Vec<(String, String)>,
    pub network: crate::NetworkPolicy,
}

/// The folders with programs, as the C library of a phone has them.
pub const PROGRAMS: &str = "/product/bin:/apex/com.android.runtime/bin:/apex/com.android.art/bin:/system_ext/bin:/system/bin:\
                            /system/xbin:/odm/bin:/vendor/bin:/vendor/xbin";

/// The user of `adb shell`, and its folder.
pub const SHELL: u32 = 2000;
const SHELL_FOLDER: &str = "/data/local/tmp";

impl Default for OsConfig {
    fn default() -> OsConfig {
        const SYSTEM: u32 = 1000;
        let folder = |path: &str, mode, uid, gid| (path.to_owned(), mode, uid, gid);
        let link = |path: &str, target: &str| (path.to_owned(), target.to_owned());
        let variable = |name: &str, value: &str| (name.to_owned(), value.to_owned());
        OsConfig {
            identity: Identity::default(),
            process_name: "app".to_owned(),
            mounts: vec![Mount {
                at: "/tmp".to_owned(),
                source: MountSource::Memory { mode: 0o1777, uid: 0, gid: 0 },
            }],
            folders: vec![
                folder("/system/bin", 0o751, 0, SHELL),
                folder("/system/app", 0o755, 0, 0),
                folder("/system/priv-app", 0o755, 0, 0),
                folder("/system/etc", 0o755, 0, 0),
                folder("/system/lib64", 0o755, 0, 0),
                folder("/vendor/lib64", 0o755, 0, SHELL),
                folder("/product", 0o755, 0, 0),
                folder("/system_ext/lib64", 0o755, 0, 0),
                folder("/odm", 0o755, 0, 0),
                folder("/oem", 0o755, 0, 0),
                folder("/apex", 0o755, 0, 0),
                folder("/linkerconfig", 0o755, 0, 0),
                folder("/mnt", 0o755, 0, SYSTEM),
                folder("/storage", 0o755, 0, 0),
                folder("/storage/emulated", 0o711, 0, 0),
                folder("/storage/self", 0o755, 0, 0),
                folder("/data", 0o771, SYSTEM, SYSTEM),
                folder("/data/app", 0o771, SYSTEM, SYSTEM),
                folder("/data/cache", 0o770, SYSTEM, 2001),
                folder("/data/data", 0o771, SYSTEM, SYSTEM),
                folder("/data/user", 0o711, SYSTEM, SYSTEM),
                folder("/data/user_de", 0o711, SYSTEM, SYSTEM),
                folder("/data/user_de/0", 0o771, SYSTEM, SYSTEM),
                folder("/data/local", 0o751, 0, 0),
                folder(SHELL_FOLDER, 0o771, SHELL, SHELL),
                folder("/data/misc", 0o1771, SYSTEM, 9998),
            ],
            links: vec![
                link("/bin", "/system/bin"),
                link("/etc", "/system/etc"),
                link("/cache", "/data/cache"),
                link("/d", "/sys/kernel/debug"),
                link("/sdcard", "/storage/self/primary"),
                link("/mnt/sdcard", "/storage/self/primary"),
                link("/storage/self/primary", "/storage/emulated/0"),
                link("/data/user/0", "/data/data"),
                link("/system/vendor", "/vendor"),
                link("/system/product", "/product"),
                link("/system/system_ext", "/system_ext"),
            ],
            temp_dir: native::temp_dir(),
            uname: Uname {
                sysname: "Linux".to_owned(),
                nodename: "localhost".to_owned(),
                release: "5.15.110-android14-11-bareapk".to_owned(),
                version: "#1 SMP PREEMPT Thu Jan 1 00:00:00 UTC 2026".to_owned(),
                machine: "aarch64".to_owned(),
                domainname: "localdomain".to_owned(),
            },
            hardware: None,
            clock: crate::PhoneClock::default(),
            environment: vec![
                variable("PATH", PROGRAMS),
                variable("ANDROID_BOOTLOGO", "1"),
                variable("ANDROID_ROOT", "/system"),
                variable("ANDROID_ASSETS", "/system/app"),
                variable("ANDROID_DATA", "/data"),
                variable("ANDROID_STORAGE", "/storage"),
                variable("ANDROID_ART_ROOT", "/apex/com.android.art"),
                variable("ANDROID_I18N_ROOT", "/apex/com.android.i18n"),
                variable("ANDROID_TZDATA_ROOT", "/apex/com.android.tzdata"),
                variable("EXTERNAL_STORAGE", "/sdcard"),
                variable("ASEC_MOUNTPOINT", "/mnt/asec"),
            ],
            properties: vec![],
            network: crate::NetworkPolicy::default(),
        }
    }
}

/// Where the parts of an Android session are on the host.
#[derive(Clone, Debug)]
pub struct AndroidLayout {
    /// The platform folder that `bareapk-image` makes.
    pub image: PathBuf,
    /// The data of the session. It gets the folders `data`, `data_de`, `shell`, `storage` and `tmp`.
    pub profile: PathBuf,
    pub package: String,
    /// Guest folder of the app, such as `/data/app/~~x==/org.example-y==`.
    pub app_dir: String,
    /// The package files: name in the guest folder (`base.apk`) and host file.
    pub apks: Vec<(String, PathBuf)>,
    /// Folder of the platform libraries in the image, such as `arm64-v8a`.
    pub abi: String,
}

const PROPERTIES: &str = "/system/build.prop";

/// Files that only the makers of the platform's image need. A phone does not have them, and the first one describes a device that no
/// session is.
const ONLY_IN_IMAGE: [&str; 4] = [
    "/system/etc/build.prop",
    "/system/etc/permissions/com.android.emulator.radio.config.xml",
    "/system/etc/permissions/com.android.sdksetup.xml",
    "/system/etc/permissions/privapp-permissions-goldfish.xml",
];

/// What a phone has in its shared storage from the start.
const SHARED_FOLDERS: [&str; 13] = [
    "Alarms",
    "Android",
    "Audiobooks",
    "DCIM",
    "Documents",
    "Download",
    "Movies",
    "Music",
    "Notifications",
    "Pictures",
    "Podcasts",
    "Recordings",
    "Ringtones",
];

impl OsConfig {
    /// The files of a phone with one app.
    pub fn android(layout: &AndroidLayout) -> Result<OsConfig> {
        let mut c = OsConfig { process_name: layout.package.clone(), ..OsConfig::default() };
        let uid = c.identity.uid;
        let (image, profile) = (&layout.image, &layout.profile);
        for dir in ["data", "data_de", "shell", "storage", "tmp"] {
            std::fs::create_dir_all(profile.join(dir))?;
        }
        for dir in ["data/cache", "data/code_cache", "data/files"] {
            std::fs::create_dir_all(profile.join(dir))?;
        }
        for dir in SHARED_FOLDERS {
            std::fs::create_dir_all(profile.join("storage").join(dir))?;
        }
        c.temp_dir = profile.join("tmp");
        // Libraries for the first Arm processors run on those of newer ones. No system has its own for them any more.
        let system_abi = if layout.abi == "armeabi" { "armeabi-v7a" } else { &layout.abi };
        let lib = format!("lib/{system_abi}");
        // Names on a device with 32-bit programs have no number.
        let (folder, linker) =
            if layout.abi.starts_with("armeabi") { ("lib", "linker") } else { ("lib64", "linker64") };
        c.uname.machine = match layout.abi.as_str() {
            "x86_64" => "x86_64",
            // What a kernel with 64 bits tells 32-bit programs.
            "armeabi-v7a" | "armeabi" => "armv8l",
            _ => "aarch64",
        }
        .to_owned();
        let system: [(&str, &str); 14] = [
            ("/system/framework/resources.jar", "framework/resources.jar"),
            ("/system/framework/framework-res.apk", "framework-res.apk"),
            ("/system/fonts", "fonts"),
            ("/system/etc", "etc"),
            (PROPERTIES, "etc/build.prop"),
            ("/system/usr/hyphen-data", "hyphen"),
            (&format!("/system/{folder}"), &lib),
            (&format!("/system/bin/{linker}"), &format!("{lib}/{linker}")),
            (&format!("/apex/com.android.runtime/{folder}/bionic"), &lib),
            ("/apex/com.android.i18n/etc/icu", "icu"),
            (&format!("/apex/com.android.i18n/{folder}"), &lib),
            (&format!("/apex/com.android.art/{folder}"), &lib),
            ("/apex/com.android.tzdata/etc/tz", "tz/tz"),
            ("/apex/com.android.tzdata/etc/icu", "tz/icu"),
        ];
        for (at, from) in system {
            // An image may lack a part, for example the hyphenation data of a small one.
            if image.join(from).exists() {
                let folder = HostFolder::read_only(image.join(from));
                // Only the system reads its properties there. Everybody else asks for them by name.
                let file_mode = if at == PROPERTIES { 0o600 } else { folder.file_mode };
                c.mounts.push(Mount::host(at, HostFolder { file_mode, ..folder }));
            }
        }
        let nothing = |at: &str| Mount { at: at.to_owned(), source: MountSource::Nothing };
        c.mounts.extend(ONLY_IN_IMAGE.map(nothing));
        if folder == "lib" {
            // As on a device with 64 bits, those libraries are there too. Nothing of them runs, but their names count.
            let wide = ["arm64-v8a", "x86_64"].map(|abi| image.join("lib").join(abi));
            if let Some(path) = wide.into_iter().find(|p| p.exists()) {
                c.mounts.push(Mount::host("/system/lib64", HostFolder::read_only(path)));
            }
            // The C library for them is older, and looks for the time zones where they were before the modules.
            c.mounts
                .push(Mount::host("/system/usr/share/zoneinfo", HostFolder::read_only(image.join("tz/tz"))));
        } else {
            // Older loaders look only here for a library of the system, whatever the app is.
            c.links.extend(["/system/lib", "/vendor/lib"].map(|at| (at.to_owned(), "lib64".to_owned())));
        }
        let package = &layout.package;
        c.mounts.push(Mount::host(
            format!("/data/data/{package}"),
            HostFolder::private(profile.join("data"), uid),
        ));
        c.mounts.push(Mount::host(
            format!("/data/user_de/0/{package}"),
            HostFolder::private(profile.join("data_de"), uid),
        ));
        c.mounts.push(Mount::host("/storage/emulated/0", HostFolder::shared(profile.join("storage"), uid)));
        // What a computer has put there is still there when the app starts again, for example the files of its tests.
        let shell = HostFolder { dir_mode: 0o771, ..HostFolder::private(profile.join("shell"), SHELL) };
        c.mounts.push(Mount::host(SHELL_FOLDER, shell));
        for (name, file) in &layout.apks {
            let mut one = HostFolder::read_only(file);
            (one.uid, one.gid, one.modified) = (1000, 1000, None);
            c.mounts.push(Mount::host(format!("{}/{name}", layout.app_dir), one));
        }
        c.folders.push((layout.app_dir.clone(), 0o755, 1000, 1000));
        Ok(c)
    }
}

impl Os {
    pub(crate) fn mount_all(
        &self,
        mounts: Vec<Mount>,
        folders: Vec<(String, u32, u32, u32)>,
        links: Vec<(String, String)>,
    ) -> Result<()> {
        let point = |at: &str, fs: std::sync::Arc<dyn crate::fs::FileSystem>| MountPoint {
            at: at.trim_end_matches('/').to_owned(),
            fs,
            root: String::new(),
            is_hidden: false,
        };
        self.mounts.add(point("", self.root_fs.clone()));
        self.mounts.add(point("/proc", self.proc_fs.clone()));
        self.mounts.add(point("/sys", self.sys_fs.clone()));
        self.mounts.add(point("/dev", self.dev_fs.clone()));
        self.root_fs.utimens("", None, Some(BUILT))?;
        for (path, mode, uid, gid) in folders {
            self.root_fs.make_dirs(&path, mode, uid, gid)?;
        }
        for (path, target) in links {
            self.root_fs.put(path.trim_start_matches('/'), None, Some(&target), 0o777)?;
        }
        for m in mounts {
            self.mount(m)?;
        }
        Ok(())
    }

    /// Adds a mount to the running session. A mount at the same path is replaced.
    pub fn mount(&self, mount: Mount) -> Result<()> {
        let is_hidden = matches!(mount.source, MountSource::Nothing);
        let fs: std::sync::Arc<dyn crate::fs::FileSystem> = match mount.source {
            MountSource::Host(folder) => HostFs::new(folder, crate::mounts::device_of(&mount.at))?,
            MountSource::Memory { mode, uid, gid } => MemoryFs::new(mode, uid, gid),
            MountSource::Nothing => Arc::new(Gone),
        };
        let at = mount.at.trim_end_matches('/').to_owned();
        if !at.starts_with('/') {
            return Err(crate::Errno::EINVAL);
        }
        self.mounts.add(MountPoint { at, fs, root: String::new(), is_hidden });
        Ok(())
    }

    pub fn unmount(&self, at: &str) -> Result<()> {
        if self.mounts.remove(at.trim_end_matches('/')) { Ok(()) } else { Err(crate::Errno::EINVAL) }
    }

    /// Puts a file with fixed contents into the file tree, owned by root. It lies in memory, and takes the place of a file that
    /// a mount has at this path.
    pub fn add_file(&self, path: &str, contents: Vec<u8>, mode: u32) -> Result<()> {
        self.root_fs.put(path.trim_start_matches('/'), Some(contents), None, mode)?;
        if self.is_covered(path) {
            self.show(path, self.root_fs.clone());
        }
        Ok(())
    }

    /// The same for a file whose contents are made when a program opens it first or asks for its size. The files that a mount
    /// has at this path cannot be read any more by their guest path when that happens. Processes that this one starts find
    /// those files again.
    pub fn add_late_file(
        &self,
        path: &str,
        make: impl FnOnce() -> Vec<u8> + Send + 'static,
        mode: u32,
    ) -> Result<()> {
        let is_covered = self.is_covered(path);
        let fs = if is_covered { &self.own_fs } else { &self.root_fs };
        fs.put_late(path.trim_start_matches('/'), Box::new(make), mode)?;
        if is_covered {
            self.show(path, fs.clone());
        }
        Ok(())
    }

    /// The same for a file whose contents come from elsewhere each time somebody reads them. No mount may lie over its path.
    pub fn add_made_file(&self, path: &str, file: Arc<dyn crate::MadeFile>) -> Result<()> {
        self.root_fs.put_made(path.trim_start_matches('/'), file, 0o644)
    }

    /// True when a mount lies over this path of the root.
    fn is_covered(&self, path: &str) -> bool {
        let covers = |m: &MountPoint| !m.at.is_empty() && path.starts_with(&format!("{}/", m.at));
        self.mounts.list().iter().any(|m| covers(m) || m.at == path)
    }

    /// Lets one file be seen where a mount lies over it.
    fn show(&self, path: &str, fs: std::sync::Arc<MemoryFs>) {
        self.mounts.add(MountPoint {
            at: path.to_owned(),
            fs,
            root: path.trim_start_matches('/').to_owned(),
            is_hidden: false,
        });
    }

    /// The host file behind a guest path, for programs of the host that need one. `None` for files without one.
    pub fn host_path(&self, path: impl AsRef<Path>) -> Option<PathBuf> {
        let path = path.as_ref().to_str()?;
        let place = self.walk("", path, true).ok()?;
        place.fs.host_path(&place.rel)
    }

    /// The files of the host in a file that [`add_made_file`](Self::add_made_file) has put there.
    pub fn host_parts(&self, path: &str) -> Vec<PathBuf> {
        self.walk("", path, true).map_or_else(|_| Vec::new(), |place| place.fs.host_parts(&place.rel))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An app for the first Arm processors finds the libraries of the system.
    #[test]
    fn every_arm_type_has_a_linker() {
        let folder = tempfile::tempdir().unwrap();
        let (image, profile) = (folder.path().join("image"), folder.path().join("profile"));
        for abi in ["armeabi-v7a", "arm64-v8a"] {
            let lib = image.join("lib").join(abi);
            std::fs::create_dir_all(&lib).unwrap();
            std::fs::write(lib.join(if abi == "arm64-v8a" { "linker64" } else { "linker" }), "").unwrap();
        }
        std::fs::create_dir_all(image.join("tz/tz")).unwrap();
        std::fs::create_dir_all(image.join("etc")).unwrap();
        std::fs::write(image.join("etc/build.prop"), "ro.build.host=builder").unwrap();
        for (abi, linker, expected) in [
            ("armeabi", "/system/bin/linker", "armeabi-v7a"),
            ("armeabi-v7a", "/system/bin/linker", "armeabi-v7a"),
            ("arm64-v8a", "/system/bin/linker64", "arm64-v8a"),
        ] {
            let layout = AndroidLayout {
                image: image.clone(),
                profile: profile.clone(),
                package: "org.example".into(),
                app_dir: "/data/app/org.example".into(),
                apks: vec![],
                abi: abi.into(),
            };
            let os = crate::Os::new(OsConfig::android(&layout).unwrap()).unwrap();
            let file = os.host_path(linker).unwrap_or_default();
            assert!(file.starts_with(image.join("lib").join(expected)), "{abi}: {}", file.display());
            for folder in ["/system/lib", "/system/lib64"] {
                assert!(os.stat(folder).is_ok_and(|s| s.is_dir()), "{abi}: {folder}");
            }
            assert_eq!(os.open(PROPERTIES, crate::abi::O_RDONLY, 0), Err(crate::Errno::EACCES));
            assert_eq!(os.stat("/system/etc/build.prop").unwrap_err(), crate::Errno::ENOENT);
        }
    }
}
