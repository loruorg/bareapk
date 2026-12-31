//! Tells for each file where it comes from and which license it has, and packs the sources that a license wants to be there.

use std::path::Path;
use std::process::Command;

use super::sources::{
    FRAMEWORK, HTTP, ICU, JAR, JAR_LICENSE, LIBCORE, NOTO, REPOSITORIES, ROBOTO, Repository, TAG, TIME_ZONES,
};
use super::{Result, folder};
use crate::java_fixtures::execute;

/// The way from the sources to the classes, for the archive.
const BUILD: &str = include_str!("build.txt");
/// The archive with the sources of the core classes.
const ARCHIVE: &str = "core-sources.tar.gz";

/// What is made of which source: names of files, their content, and the source.
const FILES: [(&str, &str, &[&Repository]); 13] = [
    ("`framework/*.dex`", "the core classes `java.*`, `javax.*`, `jdk.*` and `sun.*`", &[&LIBCORE]),
    (
        "`framework/resources.jar`",
        "settings of the core classes, changed: without the provider BouncyCastle, which is not here, and with another key store",
        &[&LIBCORE],
    ),
    ("`framework/optional/org.apache.http.legacy.dex`", "the HTTP classes of old apps", &[&HTTP]),
    ("`etc/build.prop`", "names and numbers, written for this demo", &[]),
    ("`etc/security/platform.cer`", "certificate of the platform package, made for this demo", &[]),
    ("`etc/fonts.xml`", "the list of fonts, without those that are not here", &[&FRAMEWORK]),
    ("`fonts/Roboto-Regular.ttf`", "font, changed: only its weight can vary", &[&ROBOTO]),
    ("`fonts/Noto*.ttf`", "fonts for emoji and symbols", &[&NOTO]),
    ("`fonts/DroidSansMono.ttf`", "font", &[&FRAMEWORK]),
    (
        "`icu/icudt72l.dat`",
        "rules for languages, only those for English, and small tables of old character sets",
        &[&ICU],
    ),
    ("`icu/tables/*.cnv`", "tables of large character sets, for apps that ask for one", &[&ICU]),
    ("`input/`", "layout of the keyboard", &[&FRAMEWORK]),
    ("`tz/`", "time zones", &[&TIME_ZONES]),
];

fn page() -> String {
    let mut out = format!(
        "# Platform files of the web demo\n\n\
         All files are made from open source code of Android 14 (`{TAG}`). None comes from a system image.\n\n\
         | File | Content | Source | License |\n|---|---|---|---|\n\
         | `framework/*.dex`, `framework/resources.jar`, `framework-res.apk`, `etc/compatconfig/` | all other classes of the \
         platform, and its resources in English | [android-all]({JAR}), compiled by the Robolectric project | {JAR_LICENSE} |\n"
    );
    for (name, content, sources) in FILES {
        let links: Vec<String> =
            sources.iter().map(|s| format!("[{}]({}/+/{})", s.path, s.url(), s.commit)).collect();
        let license = sources.first().map_or("Apache-2.0", |source| source.license);
        out += &format!("| {name} | {content} | {} | {license} |\n", links.join(", "));
    }
    out += &format!(
        "\n## Sources of the core classes\n\n\
         The core classes are under the GNU General Public License, version 2, with the Classpath Exception. \
         [{ARCHIVE}]({ARCHIVE}) has exactly the sources that they were compiled from, the license, and `BUILD.txt` with the way to \
         build them.\n"
    );
    out
}

/// Writes the page, the texts of the licenses, and the archive with the sources.
pub fn make(sources: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    folder::write(&to.join("platform.md"), page().as_bytes())?;
    for repository in REPOSITORIES {
        let from = sources.join(repository.name);
        let mut text = String::new();
        for file in repository.texts {
            text += &String::from_utf8_lossy(&std::fs::read(from.join(file))?);
            text.push('\n');
        }
        folder::write(&to.join(format!("{}.txt", repository.name)), text.as_bytes())?;
    }
    // The archive of a commit is always the same.
    let mut git = Command::new("git");
    git.arg("-C").arg(sources.join(LIBCORE.name));
    git.args(["archive", "--format=tar.gz", "--prefix=libcore/"]);
    git.arg(format!("--add-virtual-file=libcore/BUILD.txt:{BUILD}"));
    git.arg("-o").arg(std::path::absolute(to.join(ARCHIVE))?).arg(LIBCORE.commit).arg("--");
    execute(git.args(LIBCORE.folders).args(LIBCORE.texts))?;
    Ok(())
}
