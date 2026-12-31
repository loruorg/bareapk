//! The DEX files of the platform.

use std::path::Path;
use std::sync::Arc;

use bareapk_dex::Dex;

use super::parts::Parts;
use crate::mem::space::Space;
use crate::vm::StartError;

pub(crate) struct BootFile {
    pub dex: Dex<'static>,
    /// The name in the folder of the platform.
    pub name: String,
    /// The path that apps see.
    pub location: String,
    pub parts: Option<Arc<Parts>>,
}

/// Maps the files of the boot class path one after another. The result is the same in each session.
pub(crate) fn open_boot_files(space: &Arc<Space>, image: &Path) -> Result<Vec<BootFile>, StartError> {
    let list = image.join("framework/boot.json");
    let text =
        std::fs::read_to_string(&list).map_err(|error| StartError::Image { path: list.clone(), error })?;
    let rows = boot_list(&text).ok_or_else(|| StartError::Damaged {
        path: list.clone(),
        reason: "it is not a list of files".into(),
    })?;
    let mut files = Vec::new();
    for (file, jar) in rows {
        let path = image.join(&file);
        let map = || {
            let file = std::fs::File::open(&path)?;
            let len = file.metadata()?.len() as usize;
            space.add_file(&file, 0, len)
        };
        let bytes = map().map_err(|error| StartError::Image { path: path.clone(), error })?;
        let made = Dex::parse_all(bytes)
            .map_err(|e| StartError::Damaged { path: path.clone(), reason: e.to_string() })?;
        let parts = Parts::of(space, &path);
        files.extend(made.into_iter().map(|dex| BootFile {
            dex,
            name: file.clone(),
            location: jar.clone(),
            parts: parts.clone(),
        }));
    }
    Ok(files)
}

/// The pairs of `file` and `jar` in a list of flat objects with strings.
fn boot_list(text: &str) -> Option<Vec<(String, String)>> {
    let mut rows = Vec::new();
    for object in text.trim().strip_prefix('[')?.strip_suffix(']')?.split('}') {
        let mut strings = object.split('"').skip(1).step_by(2);
        let (mut file, mut jar) = (None, None);
        while let (Some(key), Some(value)) = (strings.next(), strings.next()) {
            match key {
                "file" => file = Some(value.to_string()),
                "jar" => jar = Some(value.to_string()),
                _ => {}
            }
        }
        if let Some(file) = file {
            rows.push((file.clone(), jar.unwrap_or(file)));
        }
    }
    (!rows.is_empty()).then_some(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_list_of_boot_files() {
        let text = r#"[ {"file": "a.dex", "jar": "/x/a.jar"}, { "jar": "/x/b.jar", "file": "b.dex" } ]"#;
        let want =
            [("a.dex", "/x/a.jar"), ("b.dex", "/x/b.jar")].map(|(a, b)| (a.to_string(), b.to_string()));
        assert_eq!(boot_list(text).unwrap(), want);
        assert!(boot_list("{}").is_none());
    }
}
