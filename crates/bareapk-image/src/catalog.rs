//! Google's list of system image packages.

use quick_xml::events::Event as Xml;

use crate::package::Abi;
use crate::write::hex;
use crate::{Error, Result};

/// Folder of the packages. The list lies in it.
pub(crate) const BASE: &str = "https://dl.google.com/android/repository/sys-img/android/";
#[cfg(not(target_arch = "wasm32"))]
const LIST: &str = "sys-img2-3.xml";
const WHAT: &str = "package list";

/// The first platform with modules as files and 64-bit images that this crate can read.
const OLDEST_API: u32 = 30;

#[derive(Clone, Debug)]
pub struct License {
    pub id: String,
    pub text: String,
}

/// Proof that the user accepted a licence text.
#[derive(Clone, Debug)]
pub struct Accepted {
    /// Only the download compares it, and there is none in a browser.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) digest: String,
}

impl License {
    /// Call this only after the user saw [`text`](Self::text) and agreed to it.
    pub fn accept(&self) -> Accepted {
        Accepted { digest: self.digest() }
    }

    pub(crate) fn digest(&self) -> String {
        use sha2::Digest;
        hex(&sha2::Sha256::digest(self.text.as_bytes()))
    }
}

/// A package that can be downloaded.
#[derive(Clone, Debug)]
pub struct Package {
    /// The name in Google's tools, for example `system-images;android-34;default;arm64-v8a`.
    pub id: String,
    /// The platform in that name, for example `34` or `37.2`.
    pub platform: String,
    pub tag: String,
    pub abi: Abi,
    pub revision: String,
    pub size: u64,
    pub sha1: String,
    pub url: String,
    license: License,
}

impl Package {
    pub fn license(&self) -> &License {
        &self.license
    }

    pub fn api(&self) -> u32 {
        self.platform.split('.').next().and_then(|n| n.parse().ok()).unwrap_or_default()
    }
}

#[derive(Clone, Debug, Default)]
pub struct Catalog {
    packages: Vec<Package>,
}

/// The fields of a package while the list is read.
#[derive(Default)]
struct Draft {
    id: String,
    major: String,
    size: String,
    sha1: String,
    url: String,
    license: String,
    channel: String,
}

impl Catalog {
    #[cfg(not(target_arch = "wasm32"))]
    pub fn fetch(http: &crate::Http) -> Result<Self> {
        Self::parse(&http.text(&format!("{BASE}{LIST}"))?)
    }

    pub fn parse(text: &str) -> Result<Self> {
        let bad = |detail: String| Error::malformed(WHAT, detail);
        let mut reader = quick_xml::Reader::from_str(text);
        let mut path: Vec<String> = Vec::new();
        let (mut licenses, mut drafts): (Vec<License>, Vec<Draft>) = Default::default();
        loop {
            match reader.read_event().map_err(|e| bad(e.to_string()))? {
                Xml::Eof => break,
                event @ (Xml::Start(_) | Xml::Empty(_)) => {
                    let (Xml::Start(tag) | Xml::Empty(tag)) = &event else { continue };
                    let name = tag.local_name().as_ref().to_owned();
                    let attribute = |key: &str| {
                        let value = tag.try_get_attribute(key).ok().flatten();
                        value.map(|v| v.value.into_owned()).unwrap_or_default()
                    };
                    match (name.as_str(), drafts.last_mut()) {
                        ("license", _) => {
                            licenses.push(License { id: attribute("id"), text: String::new() });
                        }
                        ("remotePackage", _) => {
                            drafts.push(Draft { id: attribute("path"), ..Draft::default() });
                        }
                        ("uses-license", Some(draft)) => draft.license = attribute("ref"),
                        ("channelRef", Some(draft)) => draft.channel = attribute("ref"),
                        _ => {}
                    }
                    if matches!(event, Xml::Start(_)) {
                        path.push(name);
                    }
                }
                Xml::End(_) => {
                    path.pop();
                }
                Xml::Text(text) => {
                    add_text(&path, &text, &mut licenses, &mut drafts);
                }
                Xml::CData(text) => {
                    add_text(&path, &text, &mut licenses, &mut drafts);
                }
                Xml::GeneralRef(entity) => {
                    let text = match entity.as_ref() {
                        "amp" => "&",
                        "lt" => "<",
                        "gt" => ">",
                        "quot" => "\"",
                        "apos" => "'",
                        _ => "",
                    };
                    add_text(&path, text, &mut licenses, &mut drafts);
                }
                _ => {}
            }
        }
        let packages = drafts.into_iter().filter_map(|d| package(d, &licenses).transpose());
        Ok(Self { packages: packages.collect::<Result<_>>()? })
    }

    /// All packages that BareAPK can use, as Google orders them.
    pub fn packages(&self) -> &[Package] {
        &self.packages
    }

    /// The plain Android package of a platform, for example `34`.
    pub fn find(&self, platform: &str, abi: Abi) -> Option<&Package> {
        self.packages.iter().find(|p| p.platform == platform && p.abi == abi && p.tag == "default")
    }
}

fn add_text(path: &[String], text: &str, licenses: &mut [License], drafts: &mut [Draft]) {
    let Some(name) = path.last() else { return };
    if name == "license" {
        if let Some(license) = licenses.last_mut() {
            license.text.push_str(text);
        }
        return;
    }
    let (Some(draft), Some(parent)) =
        (drafts.last_mut(), path.len().checked_sub(2).map(|n| path[n].as_str()))
    else {
        return;
    };
    match (parent, name.as_str()) {
        ("revision", "major") => draft.major.push_str(text),
        ("complete", "size") => draft.size.push_str(text),
        ("complete", "checksum") => draft.sha1.push_str(text),
        ("complete", "url") => draft.url.push_str(text),
        _ => {}
    }
}

/// Checks a draft. Packages for other processors, old platforms and test channels give `None`.
fn package(draft: Draft, licenses: &[License]) -> Result<Option<Package>> {
    let parts: Vec<&str> = draft.id.split(';').collect();
    let ["system-images", platform, tag, abi] = parts[..] else { return Ok(None) };
    let (Some(platform), Ok(abi)) = (platform.strip_prefix("android-"), abi.parse::<Abi>()) else {
        return Ok(None);
    };
    let api = platform.split('.').next().and_then(|n| n.parse::<u32>().ok());
    let usable = |api: u32| api >= OLDEST_API || platform == abi.package_platform("");
    if !api.is_some_and(usable) || draft.channel != "channel-0" {
        return Ok(None);
    }
    let bad = |what: &str| Error::malformed(WHAT, format!("{} has no {what}", draft.id));
    let license = licenses.iter().find(|l| l.id == draft.license).ok_or_else(|| bad("licence"))?;
    let sha1 = draft.sha1.trim().to_ascii_lowercase();
    if sha1.len() != 40 || !sha1.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad("SHA-1"));
    }
    // The file name goes into a path on this computer.
    let file = draft.url.trim();
    if file.is_empty() || !file.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) {
        return Err(bad("plain file name"));
    }
    Ok(Some(Package {
        platform: platform.to_owned(),
        tag: tag.to_owned(),
        abi,
        revision: draft.major.trim().to_owned(),
        size: draft.size.trim().parse().map_err(|_| bad("size"))?,
        sha1,
        url: format!("{BASE}{file}"),
        license: license.clone(),
        id: draft.id,
    }))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const TEXT: &str = r#"<?xml version='1.0'?>
<sys-img:sdk-sys-img xmlns:sys-img="x">
 <license id="l" type="text">Terms &amp; Conditions
1. Text</license>
 <channel id="channel-0">stable</channel>
 <remotePackage path="system-images;android-34;default;arm64-v8a">
  <type-details><api-level>34</api-level><abi>arm64-v8a</abi></type-details>
  <revision><major>4</major></revision>
  <uses-license ref="l"/>
  <dependencies><dependency path="emulator"><min-revision><major>29</major></min-revision></dependency></dependencies>
  <channelRef ref="channel-0"/>
  <archives><archive><complete><size>705115396</size>
   <checksum type="sha1">d9f2011131919abe952814e041f16f317242c3fa</checksum>
   <url>arm64-v8a-34_r04.zip</url></complete></archive></archives>
 </remotePackage>
 <remotePackage path="system-images;android-21;default;armeabi-v7a"><uses-license ref="l"/></remotePackage>
 <remotePackage path="system-images;android-29;default;x86_64"><uses-license ref="l"/></remotePackage>
</sys-img:sdk-sys-img>"#;

    #[test]
    fn reads_a_package_and_its_licence() {
        let catalog = Catalog::parse(TEXT).unwrap();
        assert_eq!(catalog.packages().len(), 1);
        let package = catalog.find("34", Abi::Arm64V8a).unwrap();
        assert_eq!((package.revision.as_str(), package.size, package.api()), ("4", 705_115_396, 34));
        assert_eq!(package.url, format!("{BASE}arm64-v8a-34_r04.zip"));
        assert_eq!(package.license().text, "Terms & Conditions\n1. Text");
    }

    #[test]
    fn refuses_a_file_name_that_leaves_the_folder() {
        let text = TEXT.replace("arm64-v8a-34_r04.zip", "../../x.zip");
        assert!(Catalog::parse(&text).unwrap_err().to_string().contains("plain file name"));
    }
}
