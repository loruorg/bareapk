//! APEX modules: ZIP files that hold a file system image. A compressed APEX holds another APEX.

use std::sync::Arc;

use bareapk_apk::zip::Archive;
use bytes::Bytes;

use crate::fs::{self, FileSystem};
use crate::proto::{Value, fields};
use crate::{Error, Result};

pub(crate) struct Apex {
    /// The name in its manifest, which is the folder below `/apex`. The file name may differ.
    pub name: String,
    pub files: Arc<dyn FileSystem>,
}

pub(crate) fn open(data: Bytes) -> Result<Apex> {
    let mut zip = Archive::new(data)?;
    if let Some(original) = zip.find("original_apex") {
        zip = Archive::new(zip.read(&original)?)?;
    }
    let manifest = zip.read_name("apex_manifest.pb")?;
    let name = fields("APEX manifest", &manifest)?
        .into_iter()
        .find_map(|(n, value)| match value {
            Value::Bytes(name) if n == 1 => Some(String::from_utf8_lossy(name).into_owned()),
            _ => None,
        })
        .filter(|name| !name.is_empty() && !name.contains('/'))
        .ok_or_else(|| Error::malformed("APEX manifest", "it has no name"))?;
    let payload = zip.read_name("apex_payload.img")?;
    Ok(Apex { name, files: fs::mount(Arc::new(payload))? })
}
