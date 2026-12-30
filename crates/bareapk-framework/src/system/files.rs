//! The file picker: opens, makes and chooses files and folders of the shared storage.

use std::sync::Arc;

use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::Mutex;

use super::ui;
use crate::java;
use crate::services::provider::{DOCUMENTS, create_document, document_id, fits_mime, mime_of};

const STORAGE: &str = "/storage/emulated/0";

/// What the app wants.
#[derive(Clone, Debug, PartialEq)]
enum Wish {
    /// A file with one of these types.
    File(Vec<String>),
    Folder,
    /// Nothing: a person opened the screen, and taps files to see them.
    Look,
    /// A new file with a type and a proposed name.
    New(String, String),
}

/// An entry of the folder that is shown.
#[derive(Clone, Debug, PartialEq)]
struct Line {
    label: String,
    path: String,
    is_folder: bool,
}

struct State {
    wish: Wish,
    folder: Mutex<String>,
    lines: Mutex<Vec<Line>>,
}

fn wish(env: &Env, intent: Ref) -> Result<Wish, Thrown> {
    let action = java::text_field(env, intent, "mAction")?.unwrap_or_default();
    let mime = java::text_field(env, intent, "mType")?;
    if action.ends_with(".MAIN") {
        return Ok(Wish::Look);
    }
    if action.ends_with("OPEN_DOCUMENT_TREE") {
        return Ok(Wish::Folder);
    }
    if action.ends_with("CREATE_DOCUMENT") {
        let name = ui::text_extra(env, intent, "android.intent.extra.TITLE")?;
        return Ok(Wish::New(mime.unwrap_or_default(), name.unwrap_or_default()));
    }
    let key = env.new_string("android.intent.extra.MIME_TYPES")?;
    let types = "(Ljava/lang/String;)[Ljava/lang/String;";
    let more: Ref = env.call(intent, "getStringArrayExtra", types, (key,))?;
    let mut wanted = Vec::new();
    if !more.is_null() {
        for one in env.elements::<Ref>(more)?.iter() {
            wanted.extend(java::string(env, one)?);
        }
    }
    if wanted.is_empty() {
        let is_picture = action.ends_with("PICK_IMAGES");
        // `PICK` names a table of the media in place of a type.
        let data = java::string(env, env.field(intent, "mData")?)?.unwrap_or_default();
        let table = ["image", "video", "audio"].into_iter().find(|t| data.contains(&format!("/{t}")));
        let both = || vec!["image/*".to_owned(), "video/*".to_owned()];
        wanted = match (mime, table) {
            (Some(mime), _) => vec![mime],
            (None, Some(table)) => vec![format!("{table}/*")],
            (None, None) if is_picture => both(),
            (None, None) => vec!["*/*".into()],
        };
    }
    Ok(Wish::File(wanted))
}

impl State {
    /// Reads the folder again and shows it.
    fn show(&self, env: &Env, activity: Ref, list: Ref) -> Result<(), Thrown> {
        let folder = self.folder.lock().clone();
        let os = env.vm().os();
        let mut lines = Vec::new();
        for name in crate::files::list(os, &folder).into_iter().filter(|n| !n.starts_with('.')) {
            let path = format!("{folder}/{name}");
            let is_folder = os.stat(&path).is_ok_and(|s| s.is_dir());
            let shown = match &self.wish {
                _ if is_folder => true,
                Wish::Look => true,
                Wish::File(types) => {
                    let mime = mime_of(env, &name)?;
                    types.iter().any(|t| fits_mime(t, &mime))
                }
                Wish::Folder | Wish::New(..) => false,
            };
            if shown {
                let label = if is_folder { format!("{name}/") } else { name };
                lines.push(Line { label, path, is_folder });
            }
        }
        lines.sort_by_key(|l| (!l.is_folder, l.label.to_lowercase()));
        if folder != STORAGE {
            let up = folder.rsplit_once('/').map_or(STORAGE, |(up, _)| up).to_owned();
            lines.insert(0, Line { label: "..".into(), path: up, is_folder: true });
        }
        let title = if folder == STORAGE {
            "Internal storage"
        } else {
            folder.rsplit('/').next().unwrap_or_default()
        };
        ui::set_title(env, activity, title)?;
        let labels: Vec<String> = if lines.is_empty() {
            vec!["No files here".into()]
        } else {
            lines.iter().map(|l| l.label.clone()).collect()
        };
        *self.lines.lock() = lines;
        ui::fill(env, activity, list, &labels)
    }
}

/// The address of a file or folder for apps.
fn address(env: &Env, path: &str, tree: bool) -> Result<Ref, Thrown> {
    let id = env.new_string(&document_id(path).unwrap_or_default())?;
    let method = if tree { "buildTreeDocumentUri" } else { "buildDocumentUri" };
    let types = "(Ljava/lang/String;Ljava/lang/String;)Landroid/net/Uri;";
    env.call_static("android/provider/DocumentsContract", method, types, (env.new_string(DOCUMENTS)?, id))
}

/// Opens a file with whatever can show it.
fn view(env: &Env, activity: Ref, path: &str) -> Result<(), Thrown> {
    let name = path.rsplit('/').next().unwrap_or_default();
    let mime = env.new_string(&mime_of(env, name)?)?;
    let action = env.new_string("android.intent.action.VIEW")?;
    let intent = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", (action,))?;
    let types = "(Landroid/net/Uri;Ljava/lang/String;)Landroid/content/Intent;";
    env.call::<Ref>(intent, "setDataAndType", types, (address(env, path, false)?, mime))?;
    // `FLAG_GRANT_READ_URI_PERMISSION`.
    env.call::<Ref>(intent, "addFlags", "(I)Landroid/content/Intent;", (1,))?;
    env.call(activity, "startActivity", "(Landroid/content/Intent;)V", (intent,))
}

fn give_file(env: &Env, activity: Ref, path: &str) -> Result<(), Thrown> {
    give(env, activity, path, false)
}

/// Ends the screen with the address of a file or folder.
fn give(env: &Env, activity: Ref, path: &str, tree: bool) -> Result<(), Thrown> {
    let uri = address(env, path, tree)?;
    let data = env.new_object("android/content/Intent", "()V", ())?;
    env.call::<Ref>(data, "setData", "(Landroid/net/Uri;)Landroid/content/Intent;", (uri,))?;
    // The rights to read and to write, for good, and for a tree also for all that is in it.
    let flags = 1 | 2 | 0x40 | if tree { 0x80 } else { 0 };
    env.call::<Ref>(data, "addFlags", "(I)Landroid/content/Intent;", (flags,))?;
    ui::finish(env, activity, data)
}

pub(super) fn open(env: &Env, activity: Ref) -> Result<(), Thrown> {
    let state = Arc::new(State {
        wish: wish(env, ui::intent(env, activity)?)?,
        folder: Mutex::new(STORAGE.to_owned()),
        lines: Mutex::default(),
    });
    let screen = Arc::new(env.global(activity));
    let content = ui::column(env, activity)?;
    // The list is in its own listener, so it is found through a slot.
    let slot = Arc::new(Mutex::new(None::<Arc<bareapk_vm::Global>>));
    let (own, seen, place) = (state.clone(), screen.clone(), slot.clone());
    let list = ui::list(env, activity, move |env, at| {
        let Some(line) = own.lines.lock().get(at).cloned() else { return Ok(()) };
        if !line.is_folder {
            let act = if own.wish == Wish::Look { view } else { give_file };
            return act(env, seen.get(env), &line.path);
        }
        *own.folder.lock() = line.path;
        let list = place.lock().clone();
        list.map_or(Ok(()), |list| own.show(env, seen.get(env), list.get(env)))
    })?;
    *slot.lock() = Some(Arc::new(env.global(list)));
    match &state.wish {
        Wish::File(_) | Wish::Look => {}
        Wish::Folder => {
            let (own, seen) = (state.clone(), screen.clone());
            let use_it = move |env: &Env| {
                let folder = own.folder.lock().clone();
                give(env, seen.get(env), &folder, true)
            };
            ui::add(env, content, ui::button(env, activity, "Use this folder", use_it)?)?;
        }
        Wish::New(mime, name) => {
            let field =
                env.new_object("android/widget/EditText", "(Landroid/content/Context;)V", (activity,))?;
            env.call::<()>(field, "setSingleLine", "(Z)V", (true,))?;
            ui::set_text(env, field, name)?;
            ui::add(env, content, field)?;
            let (own, seen, field, mime) = (state.clone(), screen.clone(), env.global(field), mime.clone());
            let save = move |env: &Env| {
                let name = env.call(field.get(env), "getText", "()Landroid/text/Editable;", ())?;
                let name = java::string(env, name)?.unwrap_or_default();
                let folder = own.folder.lock().clone();
                let path = create_document(env, &folder, &mime, &name)?;
                give(env, seen.get(env), &path, false)
            };
            ui::add(env, content, ui::button(env, activity, &ui::text(env, activity, "ok")?, save)?)?;
        }
    }
    ui::add(env, content, list)?;
    ui::show(env, activity, content)?;
    state.show(env, activity, list)
}
