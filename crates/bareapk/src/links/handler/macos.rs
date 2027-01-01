//! macOS gives links only to a program with a bundle. So a session makes a small one beside its ticket, with this program in it.
//! The system starts that for a link, and it ends as soon as the session has the link.

use std::{
    fs::File,
    io,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    time::Duration,
};

use objc2::{
    DefinedClass as _, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{NSObject, NSObjectProtocol, ProtocolObject},
};
use objc2_app_kit::{NSApplication, NSApplicationDelegate, NSWorkspace};
use objc2_core_foundation::CFURL;
use objc2_foundation::{NSArray, NSString, NSURL};

use crate::{Runtime, links};

const BUNDLE: &str = "BareAPK Links.app";
const PROGRAM: &str = "bareapk";
/// The system tells the link right after the start.
const PATIENCE: Duration = Duration::from_secs(10);

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn LSRegisterURL(bundle: &CFURL, again: u8) -> i32;
}

/// The program of the system that takes a bundle out of the list. There is no function for that.
const LIST: &str = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";

/// The bundle of a session, until this value goes. None when other programs have all schemes of the app. The folder of the ticket goes
/// after it, and the bundle with that.
pub struct Handler(Option<PathBuf>);

impl Drop for Handler {
    fn drop(&mut self) {
        if let Some(bundle) = &self.0 {
            unlist(bundle);
        }
    }
}

/// Takes the bundle of a session that has died out of the list.
pub fn forget(ticket: &Path) {
    let bundle = ticket.join(BUNDLE);
    if bundle.exists() {
        unlist(&bundle);
    }
}

fn unlist(bundle: &Path) {
    // An entry that stays names a folder that is gone, and the system skips it.
    let quiet =
        || Command::new(LIST).arg("-u").arg(bundle).stdout(Stdio::null()).stderr(Stdio::null()).status();
    let _ = quiet();
}

enum Owner {
    Nobody,
    /// A bundle of BareAPK, of this session or of one before it.
    Own,
    /// Another program, or a scheme that the system does not take.
    Other,
}

/// Who gets the links with a scheme.
fn owner(scheme: &str) -> Owner {
    let Some(link) = NSURL::URLWithString(&NSString::from_str(&format!("{scheme}:"))) else {
        return Owner::Other;
    };
    match NSWorkspace::sharedWorkspace().URLForApplicationToOpenURL(&link) {
        None => Owner::Nobody,
        Some(program) if program.to_file_path().is_some_and(|path| path.ends_with(BUNDLE)) => Owner::Own,
        Some(_) => Owner::Other,
    }
}

fn list(ticket: &str, title: &str, schemes: &[String]) -> String {
    let title: String = title.chars().filter(|c| !c.is_control()).collect();
    let title = title.replace('&', "&amp;").replace('<', "&lt;");
    let schemes: String = schemes.iter().map(|scheme| format!("<string>{scheme}</string>")).collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.bareapk.links.{ticket}</string>
<key>CFBundleName</key><string>{title}</string>
<key>CFBundleDisplayName</key><string>{title}</string>
<key>CFBundleExecutable</key><string>{PROGRAM}</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>{version}</string>
<key>LSUIElement</key><true/>
<key>CFBundleURLTypes</key><array><dict>
<key>CFBundleURLName</key><string>{title}</string>
<key>CFBundleURLSchemes</key><array>{schemes}</array>
</dict></array>
</dict></plist>
"#,
        version = env!("CARGO_PKG_VERSION"),
    )
}

/// Writes the bundle. The program is a copy of the bytes, so the bundle stays whole when somebody updates BareAPK.
fn make(bundle: &Path, program: &Path, list: &str) -> io::Result<()> {
    let contents = bundle.join("Contents");
    let own = contents.join("MacOS").join(PROGRAM);
    std::fs::create_dir_all(contents.join("MacOS"))?;
    let mut from = File::open(program)?;
    let mut to = File::create(&own)?;
    io::copy(&mut from, &mut to)?;
    to.set_permissions(from.metadata()?.permissions())?;
    std::fs::write(contents.join("Info.plist"), list)
}

impl Handler {
    /// Puts a session into the list. Gives the schemes that stay with other programs.
    pub fn new(
        ticket: &Path,
        program: &Path,
        title: &str,
        schemes: &[String],
    ) -> Result<(Self, Vec<String>), String> {
        let (taken, free): (Vec<_>, Vec<_>) =
            schemes.iter().cloned().partition(|scheme| matches!(owner(scheme), Owner::Other));
        if free.is_empty() {
            return Ok((Self(None), taken));
        }
        let (bundle, name) = (ticket.join(BUNDLE), ticket.file_name().unwrap_or_default().to_string_lossy());
        make(&bundle, program, &list(&name, title, &free)).map_err(|error| error.to_string())?;
        let url = CFURL::from_directory_path(&bundle).ok_or("the system has no address for its folder")?;
        // SAFETY: the address lives during the call.
        let error = unsafe { LSRegisterURL(&url, 1) };
        if error != 0 {
            return Err(format!("the system refuses the bundle ({error})"));
        }
        let own = Self(Some(bundle));
        // The list has such a program, and yet nobody gets the link.
        if matches!(owner(&free[0]), Owner::Nobody) {
            return Err("macOS starts nothing for them, as it does when the data folder is in a folder for temporary files".into());
        }
        Ok((own, taken))
    }
}

pub fn before_delivery() {}

define_class!(
    // SAFETY: `NSObject` has no rules for a class below it, and this one has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = PathBuf]
    struct Taker;

    // SAFETY: the protocol has no rules.
    unsafe impl NSObjectProtocol for Taker {}

    // SAFETY: the method has the types of the protocol.
    unsafe impl NSApplicationDelegate for Taker {
        #[unsafe(method(application:openURLs:))]
        fn open(&self, _: &NSApplication, links: &NSArray<NSURL>) {
            let links = links.iter().filter_map(|link| link.absoluteString());
            let give = |link: Retained<NSString>| {
                Runtime::in_folder(self.ivars())
                    .and_then(|runtime| links::deliver(&runtime, &link.to_string()))
            };
            let failed = links
                .map(give)
                .filter_map(Result::err)
                .inspect(|failure| eprintln!("error: {failure}"))
                .count();
            std::process::exit(i32::from(failed > 0));
        }
    }
);

/// Does the work of the program in a bundle, when this is one: it takes a link from the system and gives it to the session.
pub fn run_bundle() -> Option<ExitCode> {
    let program = std::env::current_exe().ok()?;
    let bundle = program.ancestors().nth(3).filter(|bundle| bundle.ends_with(BUNDLE))?;
    // The bundle is in the folder of a ticket, and the folder of the tickets is in the data folder.
    let data = bundle.ancestors().nth(3)?.to_owned();
    let main = MainThreadMarker::new()?;
    std::thread::spawn(|| {
        std::thread::sleep(PATIENCE);
        std::process::exit(1);
    });
    let taker = Taker::alloc(main).set_ivars(data);
    // SAFETY: `init` of `NSObject` takes nothing and gives the object back.
    let taker: Retained<Taker> = unsafe { msg_send![super(taker), init] };
    let app = NSApplication::sharedApplication(main);
    app.setDelegate(Some(ProtocolObject::from_ref(&*taker)));
    app.run();
    Some(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_reads_the_list_of_a_bundle() {
        let folder = tempfile::tempdir().unwrap();
        let bundle = folder.path().join(BUNDLE);
        let program = std::env::current_exe().unwrap();
        make(&bundle, &program, &list("1", "Me & <My> Mail", &["org.example".into(), "ex".into()])).unwrap();
        let file = bundle.join("Contents/Info.plist");
        let read = |key: &str| {
            let plutil = std::process::Command::new("plutil")
                .args(["-extract", key, "raw", "-o", "-"])
                .arg(&file)
                .output();
            String::from_utf8(plutil.unwrap().stdout).unwrap().trim().to_owned()
        };
        assert_eq!(read("CFBundleName"), "Me & <My> Mail");
        assert_eq!(read("CFBundleURLTypes.0.CFBundleURLSchemes.1"), "ex");
        assert!(matches!(owner("https"), Owner::Other));
        assert!(matches!(owner("bareapk-nobody-has-this"), Owner::Nobody));
    }
}
