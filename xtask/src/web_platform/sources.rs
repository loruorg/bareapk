//! What the platform of the web demo is made of. All of it is open source, and nothing comes from a system image.

use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest, Sha256};

use super::Result;
use crate::java_fixtures::execute;

/// The release of all repositories. It has the same build number as the compiled framework.
pub const TAG: &str = "android-14.0.0_r13";
const HOST: &str = "https://android.googlesource.com/platform";

pub struct Repository {
    /// Its folder in the work folder.
    pub name: &'static str,
    pub path: &'static str,
    /// What the tag names. A download with another content is refused.
    pub commit: &'static str,
    /// The folders that are read. An empty list means only the files at the top.
    pub folders: &'static [&'static str],
    pub license: &'static str,
    /// The files with the text of the license.
    pub texts: &'static [&'static str],
}

pub const LIBCORE: Repository = Repository {
    name: "libcore",
    path: "libcore",
    commit: "4ce63484144d6e245ad55e7a0027ea075cbd804c",
    folders: &[
        "ojluni/src/main/java",
        "ojluni/src/main/resources",
        "ojluni/src/lambda/java",
        "luni/src/main/java/java/security",
        "luni/src/main/java/java/util/logging",
        "luni/src/module/java",
    ],
    license: "GPL-2.0 with the Classpath Exception",
    texts: &["ojluni/src/main/LICENSE", "ojluni/src/main/NOTICE", "NOTICE"],
};

pub const ICU: Repository = Repository {
    name: "icu",
    path: "external/icu",
    commit: "29f149a06ec84c4da6da53f36a354042140a7af6",
    folders: &["icu4c/source/stubdata"],
    license: "Unicode License",
    texts: &["NOTICE"],
};

pub const FRAMEWORK: Repository = Repository {
    name: "base",
    path: "frameworks/base",
    commit: "6e47c7075b91983ae501114425ea25e6df7690c8",
    folders: &["data/fonts", "data/keyboards", "data/etc"],
    license: "Apache-2.0",
    texts: &["NOTICE", "data/fonts/NOTICE"],
};

pub const TIME_ZONES: Repository = Repository {
    name: "timezone",
    path: "system/timezone",
    commit: "d466bc432e20e633f20aaf503667e580cdf4dda7",
    folders: &["output_data"],
    license: "public domain (IANA time zones), Unicode License (names for ICU)",
    texts: &["output_data/iana/NOTICE", "output_data/icu_overlay/LICENSE"],
};

pub const ROBOTO: Repository = Repository {
    name: "roboto",
    path: "external/roboto-fonts",
    commit: "9c446177df2e911b7193e88b04c22d974cfcab1a",
    folders: &[],
    license: "Apache-2.0",
    texts: &["NOTICE"],
};

pub const NOTO: Repository = Repository {
    name: "noto",
    path: "external/noto-fonts",
    commit: "45187db88de0769ca50322e04da8b160475be5b7",
    folders: &["emoji-compat/font", "notosanssymbols"],
    license: "OFL-1.1",
    texts: &["emoji-compat/LICENSE_OFL", "emoji-compat/LICENSE_UNICODE", "notosanssymbols/NOTICE"],
};

pub const HTTP: Repository = Repository {
    name: "apache-http",
    path: "external/apache-http",
    commit: "0bbd5408982f09c7e290a4aa528e1bb992ddca73",
    folders: &["src", "android/src"],
    license: "Apache-2.0",
    texts: &["NOTICE"],
};

pub const REPOSITORIES: [&Repository; 7] = [&LIBCORE, &ICU, &FRAMEWORK, &TIME_ZONES, &ROBOTO, &NOTO, &HTTP];

/// The classes and resources of the framework, compiled by the Robolectric project from the sources of AOSP.
pub const JAR: &str = "https://repo1.maven.org/maven2/org/robolectric/android-all/14-robolectric-10818077/\
                       android-all-14-robolectric-10818077.jar";
const JAR_NAME: &str = "org.robolectric:android-all:14-robolectric-10818077";
pub const JAR_LICENSE: &str = "Apache-2.0";
const JAR_SHA256: &str = "6be2218c6a53fe3c57bc22ebdc723edcb7270a8a6f187545708aa5c0ed813977";

impl Repository {
    pub fn url(&self) -> String {
        format!("{HOST}/{}", self.path)
    }

    /// Gets the folders, unless they are there.
    fn fetch(&self, to: &Path) -> Result<()> {
        let folder = to.join(self.name);
        let git = |arguments: &[&str]| {
            let mut command = Command::new("git");
            execute(command.arg("-C").arg(&folder).args(arguments))
        };
        if !folder.join(".git").is_dir() {
            println!("getting {}", self.path);
            let options =
                ["clone", "--quiet", "--depth", "1", "--filter=blob:none", "--sparse", "--branch", TAG];
            let mut command = Command::new("git");
            command.args(["-c", "advice.detachedHead=false"]).args(options);
            execute(command.arg(self.url()).arg(&folder))?;
        }
        let head = git(&["rev-parse", "HEAD"])?.stdout;
        let head = String::from_utf8_lossy(&head).trim().to_owned();
        if head != self.commit {
            let place = folder.display();
            return Err(
                format!("{place} has the commit {head}, and {TAG} is {}. Delete it", self.commit).into()
            );
        }
        let set = ["sparse-checkout", "set"].iter().chain(self.folders).copied().collect::<Vec<_>>();
        git(&set).map(|_| ())
    }
}

/// The name and the version of each source, for the folder itself.
pub fn names() -> Vec<String> {
    let repository = |r: &Repository| format!("AOSP platform/{}:{TAG}:{}", r.path, r.commit);
    [JAR_NAME.to_owned()].into_iter().chain(REPOSITORIES.into_iter().map(repository)).collect()
}

/// Gets everything that is missing in a folder, and gives the path of the JAR.
pub fn fetch(to: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(to)?;
    REPOSITORIES.iter().try_for_each(|repository| repository.fetch(to))?;
    let jar = to.join("android-all.jar");
    if !jar.exists() {
        println!("getting {JAR}");
        let part = to.join("android-all.part");
        execute(
            Command::new("curl")
                .args(["--fail", "--silent", "--show-error", "--location", JAR, "-o"])
                .arg(&part),
        )?;
        std::fs::rename(&part, &jar)?;
    }
    let sum: String = Sha256::digest(std::fs::read(&jar)?).iter().map(|b| format!("{b:02x}")).collect();
    if sum != JAR_SHA256 {
        return Err(format!("{} is not the file that this command knows. Delete it", jar.display()).into());
    }
    Ok(jar)
}
