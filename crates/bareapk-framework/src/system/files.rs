//! The file picker: opens, makes and chooses files and folders of the shared storage and of the places that the app offers.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, OnceLock, Weak};

use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::places::{self, Document};
use super::{capture, ui, work};
use crate::java;
use crate::services::provider::{
    DOCUMENTS, Uri, create_document, document_id, document_path, fits_mime, grant, mime_of,
};

const STORAGE: &str = "/storage/emulated/0";
const STORAGE_NAME: &str = "Internal storage";
const DOWNLOADS: &str = "content://com.android.externalstorage.documents/document/primary%3ADownload";
/// The package of the file picker of phones.
pub(super) const OF_PHONES: &str = "com.android.documentsui";

/// If a view of this type is one of the file picker.
pub(super) fn has_type(mime: &str) -> bool {
    ["vnd.android.document/root", places::FOLDER].contains(&mime)
}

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
    /// What a camera would make, for this action.
    Capture(String),
}

/// A file, a folder, or the list of all places.
#[derive(Clone, Debug, PartialEq)]
enum Place {
    All,
    /// A path of the shared storage.
    Device(String),
    Offered {
        authority: String,
        document: Document,
    },
}

impl Place {
    fn name(&self) -> &str {
        match self {
            Self::All => "Files",
            Self::Device(path) if path == STORAGE => STORAGE_NAME,
            Self::Device(path) => path.rsplit('/').next().unwrap_or_default(),
            Self::Offered { document, .. } => &document.name,
        }
    }

    /// The address for apps. `method` says of what kind.
    fn address(&self, env: &Env, method: &str) -> Result<Ref, Thrown> {
        match self {
            Self::All => Ok(Ref::NULL),
            Self::Device(path) => {
                places::address(env, method, DOCUMENTS, &document_id(path).unwrap_or_default())
            }
            Self::Offered { authority, document } => places::address(env, method, authority, &document.id),
        }
    }
}

/// What a tap on a line opens.
#[derive(Clone, Debug, PartialEq)]
enum Line {
    /// The folder before this one.
    Back,
    Folder(Place),
    File(Place),
}

impl Line {
    fn label(&self) -> String {
        match self {
            Self::Back => "..".into(),
            Self::Folder(place) => format!("{}/", place.name()),
            Self::File(place) => place.name().to_owned(),
        }
    }
}

/// The folders that lead to an address of a document, or nothing for an address that is none.
fn way_to(env: &Env, uri: &Uri) -> Vec<Place> {
    let parts = uri.parts();
    let id = match parts[..] {
        ["document", id] | ["tree", id] | ["tree", _, "document", id] => id,
        _ => return Vec::new(),
    };
    if uri.authority != DOCUMENTS {
        let name = id.rsplit(['/', ':']).find(|part| !part.is_empty()).unwrap_or(id).to_owned();
        let document = Document { id: id.to_owned(), name, mime: places::FOLDER.into() };
        return vec![Place::Offered { authority: uri.authority.clone(), document }];
    }
    let path = document_path(id).unwrap_or_default();
    let mut folder = STORAGE.to_owned();
    let mut way = vec![Place::Device(folder.clone())];
    for part in path.strip_prefix(STORAGE).unwrap_or_default().split('/').filter(|part| !part.is_empty()) {
        folder = format!("{folder}/{part}");
        // The last part can be a file.
        if !env.disk(|os| os.stat(&folder)).is_ok_and(|s| s.is_dir()) {
            break;
        }
        way.push(Place::Device(folder.clone()));
    }
    way
}

/// The address where the screen shall start, if the intent has one.
fn first_address(env: &Env, intent: Ref) -> Result<Option<Uri>, Thrown> {
    // `DocumentsContract.EXTRA_INITIAL_URI`.
    let extra = ui::object_extra(env, intent, "android.provider.extra.INITIAL_URI")?;
    let given = if extra.is_null() { env.field(intent, "mData")? } else { extra };
    if java::text_field(env, intent, "mAction")?.is_some_and(|action| action.ends_with(".VIEW_DOWNLOADS")) {
        return Ok(Some(Uri::parse(DOWNLOADS)));
    }
    Ok(java::string(env, given)?.map(|text| Uri::parse(&text)))
}

/// The pickers that are open. Their views hold them.
#[derive(Default)]
struct Pickers(Mutex<Vec<Weak<State>>>);

/// The back key goes to the folder before this one. Gives false when there is none.
pub(super) fn back(env: &Env, activity: Ref) -> Result<bool, Thrown> {
    let own = {
        let pickers = env.vm().extension::<Pickers>();
        let mut pickers = pickers.0.lock();
        pickers.retain(|picker| picker.strong_count() > 0);
        pickers.iter().filter_map(Weak::upgrade).find(|state| state.screen.get(env) == activity)
    };
    let is_deeper = |state: &Arc<State>| state.way.lock().len() > state.first.load(Relaxed);
    let Some(own) = own.filter(is_deeper) else { return Ok(false) };
    own.way.lock().pop();
    own.show(env).map(|()| true)
}

struct State {
    wish: Wish,
    screen: Arc<Global>,
    list: OnceLock<Global>,
    /// The button that takes the folder that is shown.
    button: OnceLock<Global>,
    /// The folder that is shown, after those that lead to it.
    way: Mutex<Vec<Place>>,
    /// How many folders `way` had at the start. There the back key closes the screen.
    first: AtomicUsize,
    /// The authority and the name of a place that opens when the places are known.
    wanted: Mutex<Option<(String, String)>>,
    lines: Mutex<Vec<Line>>,
    /// Counts the folders that were shown, so what comes too late is known.
    turn: AtomicU32,
}

fn wish(env: &Env, intent: Ref) -> Result<Wish, Thrown> {
    let action = java::text_field(env, intent, "mAction")?.unwrap_or_default();
    let mime = java::text_field(env, intent, "mType")?;
    if [".MAIN", ".VIEW", ".VIEW_DOWNLOADS"].iter().any(|end| action.ends_with(end)) {
        return Ok(Wish::Look);
    }
    if action.ends_with("OPEN_DOCUMENT_TREE") {
        return Ok(Wish::Folder);
    }
    if capture::is_one(&action) {
        return Ok(Wish::Capture(action));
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
    fn here(&self) -> Place {
        self.way.lock().last().cloned().unwrap_or(Place::All)
    }

    fn is_wanted(&self, mime: &str) -> bool {
        match &self.wish {
            Wish::Look => true,
            Wish::File(types) => types.iter().any(|t| fits_mime(t, mime)),
            Wish::Capture(action) => fits_mime(capture::mime(action), mime),
            Wish::Folder | Wish::New(..) => false,
        }
    }

    fn device_lines(&self, env: &Env, folder: &str) -> Result<Vec<Line>, Thrown> {
        let all = env.disk(|os| {
            let names = crate::files::list(os, folder).into_iter().filter(|n| !n.starts_with('.'));
            let look = |name: String| {
                let path = format!("{folder}/{name}");
                let is_folder = os.stat(&path).is_ok_and(|s| s.is_dir());
                (name, path, is_folder)
            };
            names.map(look).collect::<Vec<_>>()
        });
        let mut lines = Vec::new();
        for (name, path, is_folder) in all {
            if is_folder {
                lines.push(Line::Folder(Place::Device(path)));
            } else if self.is_wanted(&mime_of(env, &name)?) {
                lines.push(Line::File(Place::Device(path)));
            }
        }
        Ok(lines)
    }

    /// Reads the folder and shows it. What an app offers comes later.
    fn show(self: &Arc<Self>, env: &Env) -> Result<(), Thrown> {
        let turn = self.turn.fetch_add(1, Relaxed) + 1;
        let here = self.here();
        ui::set_title(env, self.screen.get(env), here.name())?;
        if let Some(button) = self.button.get() {
            env.call::<()>(button.get(env), "setEnabled", "(Z)V", (here != Place::All,))?;
        }
        let own = self.clone();
        match here {
            Place::Device(folder) => self.put(env, self.device_lines(env, &folder)?, "No files here"),
            Place::All => {
                let storage = Line::Folder(Place::Device(STORAGE.into()));
                self.put(env, vec![storage.clone()], "")?;
                work::apart(env, places::roots, move |env, roots| {
                    let (mut lines, roots) = (vec![storage], roots.unwrap_or_default());
                    let wanted = own.wanted.lock().take();
                    if let Some((authority, name)) = wanted
                        && let Some(root) = roots.iter().find(|r| r.authority == authority && r.name == name)
                        && let Some(Line::Folder(place)) = own.root(root.clone())
                    {
                        own.way.lock().push(place);
                        own.first.fetch_add(1, Relaxed);
                        return own.show(env);
                    }
                    lines.extend(roots.into_iter().filter_map(|r| own.root(r)));
                    own.put_later(env, turn, lines, "")
                })
            }
            Place::Offered { authority, document } => {
                self.put(env, Vec::new(), "Loading\u{2026}")?;
                let from = authority.clone();
                let ask = move |env: &Env| places::children(env, &from, &document.id);
                work::apart(env, ask, move |env, found| {
                    let empty = found.as_ref().err().cloned().unwrap_or_else(|| "No files here".into());
                    let lines = found.unwrap_or_default().into_iter().filter_map(|document| {
                        let (is_folder, fits) = (document.is_folder(), own.is_wanted(&document.mime));
                        let place = Place::Offered { authority: authority.clone(), document };
                        if is_folder { Some(Line::Folder(place)) } else { fits.then_some(Line::File(place)) }
                    });
                    own.put_later(env, turn, lines.collect(), &empty)
                })
            }
        }
    }

    /// The line of a place, if it can do what the app wants.
    fn root(&self, root: places::Root) -> Option<Line> {
        let fits = match self.wish {
            Wish::Folder => root.has_trees(),
            Wish::New(..) => root.can_create(),
            Wish::File(_) | Wish::Look | Wish::Capture(_) => true,
        };
        let document = Document { id: root.id, name: root.title, mime: String::new() };
        fits.then_some(Line::Folder(Place::Offered { authority: root.authority, document }))
    }

    /// Shows lines, if the person did not go to another folder meanwhile.
    fn put_later(&self, env: &Env, turn: u32, lines: Vec<Line>, empty: &str) -> Result<(), Thrown> {
        if self.turn.load(Relaxed) == turn { self.put(env, lines, empty) } else { Ok(()) }
    }

    /// Shows lines, or a text in place of none.
    fn put(&self, env: &Env, mut lines: Vec<Line>, empty: &str) -> Result<(), Thrown> {
        if self.here() != Place::All {
            lines.sort_by_cached_key(|l| (matches!(l, Line::File(_)), l.label().to_lowercase()));
        }
        let mut labels: Vec<String> = lines.iter().map(Line::label).collect();
        if lines.is_empty() && !empty.is_empty() {
            labels.push(empty.to_owned());
        }
        if self.way.lock().len() > 1 {
            lines.insert(0, Line::Back);
            labels.insert(0, Line::Back.label());
        }
        *self.lines.lock() = lines;
        let Some(list) = self.list.get() else { return Ok(()) };
        ui::fill(env, self.screen.get(env), list.get(env), &labels)
    }

    fn tapped(self: &Arc<Self>, env: &Env, at: usize) -> Result<(), Thrown> {
        let Some(line) = self.lines.lock().get(at).cloned() else { return Ok(()) };
        match line {
            Line::Back => drop(self.way.lock().pop()),
            Line::Folder(place) => self.way.lock().push(place),
            Line::File(place) if self.wish == Wish::Look => return self.view(env, &place),
            Line::File(place) => {
                let uri = place.address(env, "buildDocumentUri")?;
                if let Wish::Capture(action) = &self.wish {
                    let address = java::string(env, uri)?.unwrap_or_default();
                    grant(env, &address);
                    if capture::answer(env, &self.screen, action, &address)? {
                        return Ok(());
                    }
                }
                return self.give(env, uri, false);
            }
        }
        self.show(env)
    }

    /// Opens a file with whatever can show it.
    fn view(&self, env: &Env, file: &Place) -> Result<(), Thrown> {
        let mime = match file {
            Place::Offered { document, .. } => document.mime.clone(),
            other => mime_of(env, other.name())?,
        };
        let (mime, action) = (env.new_string(&mime)?, env.new_string("android.intent.action.VIEW")?);
        let intent = env.new_object("android/content/Intent", "(Ljava/lang/String;)V", (action,))?;
        let types = "(Landroid/net/Uri;Ljava/lang/String;)Landroid/content/Intent;";
        let uri = file.address(env, "buildDocumentUri")?;
        env.call::<Ref>(intent, "setDataAndType", types, (uri, mime))?;
        // `FLAG_GRANT_READ_URI_PERMISSION`.
        env.call::<Ref>(intent, "addFlags", "(I)Landroid/content/Intent;", (1,))?;
        env.call(self.screen.get(env), "startActivity", "(Landroid/content/Intent;)V", (intent,))
    }

    /// Ends the screen with the address of a file or folder.
    fn give(&self, env: &Env, uri: Ref, tree: bool) -> Result<(), Thrown> {
        let data = env.new_object("android/content/Intent", "()V", ())?;
        env.call::<Ref>(data, "setData", "(Landroid/net/Uri;)Landroid/content/Intent;", (uri,))?;
        // The rights to read and to write, for good, and for a tree also for all that is in it.
        let flags = 1 | 2 | 0x40 | if tree { 0x80 } else { 0 };
        grant(env, &java::string(env, uri)?.unwrap_or_default());
        env.call::<Ref>(data, "addFlags", "(I)Landroid/content/Intent;", (flags,))?;
        ui::finish(env, self.screen.get(env), data)
    }

    /// Makes the new file in the folder that is shown and ends the screen with it.
    fn create(self: &Arc<Self>, env: &Env, mime: &str, name: &str) -> Result<(), Thrown> {
        match self.here() {
            Place::All => Ok(()),
            Place::Device(folder) => {
                let file = Place::Device(create_document(env, &folder, mime, name)?);
                self.give(env, file.address(env, "buildDocumentUri")?, false)
            }
            Place::Offered { authority, document } => {
                let (own, mime, name) = (self.clone(), mime.to_owned(), name.to_owned());
                let make = move |env: &Env| places::create(env, &authority, &document.id, &mime, &name);
                work::apart(env, make, move |env, made| match made {
                    Ok(address) => own.give(env, Uri::object(env, &address)?, false),
                    Err(reason) => ui::toast(env, own.screen.get(env), &reason),
                })
            }
        }
    }

    /// The button that takes the folder, with the field for a name before it.
    fn add_button(self: &Arc<Self>, env: &Env, content: Ref) -> Result<(), Thrown> {
        let (own, activity) = (self.clone(), self.screen.get(env));
        let button = match &self.wish {
            Wish::File(_) | Wish::Look | Wish::Capture(_) => return Ok(()),
            Wish::Folder => ui::button(env, activity, "Use this folder", move |env| {
                own.give(env, own.here().address(env, "buildTreeDocumentUri")?, true)
            })?,
            Wish::New(mime, name) => {
                let types = "(Landroid/content/Context;)V";
                let field = env.new_object("android/widget/EditText", types, (activity,))?;
                env.call::<()>(field, "setSingleLine", "(Z)V", (true,))?;
                ui::set_text(env, field, name)?;
                ui::add(env, content, field)?;
                let (field, mime) = (env.global(field), mime.clone());
                ui::button(env, activity, &ui::text(env, activity, "ok")?, move |env| {
                    let name = env.call(field.get(env), "getText", "()Landroid/text/Editable;", ())?;
                    own.create(env, &mime, &java::string(env, name)?.unwrap_or_default())
                })?
            }
        };
        ui::add(env, content, button)?;
        let _ = self.button.set(env.global(button));
        Ok(())
    }
}

pub(super) fn open(env: &Env, activity: Ref) -> Result<(), Thrown> {
    let intent = ui::intent(env, activity)?;
    let first = first_address(env, intent)?;
    let mut way = if places::exist(env) { vec![Place::All] } else { Vec::new() };
    way.extend(first.iter().flat_map(|uri| way_to(env, uri)));
    let wanted = first.and_then(|uri| match uri.parts()[..] {
        ["root", name] => Some((uri.authority.clone(), name.to_owned())),
        _ => None,
    });
    if way.is_empty() {
        way.push(Place::Device(STORAGE.into()));
    }
    let state = Arc::new(State {
        wish: wish(env, intent)?,
        screen: Arc::new(env.global(activity)),
        list: OnceLock::new(),
        button: OnceLock::new(),
        first: AtomicUsize::new(way.len()),
        way: Mutex::new(way),
        wanted: Mutex::new(wanted),
        lines: Mutex::default(),
        turn: AtomicU32::new(0),
    });
    env.vm().extension::<Pickers>().0.lock().push(Arc::downgrade(&state));
    let content = ui::column(env, activity)?;
    state.add_button(env, content)?;
    let own = state.clone();
    let list = ui::list(env, activity, move |env, at| own.tapped(env, at))?;
    let _ = state.list.set(env.global(list));
    ui::add(env, content, list)?;
    ui::show(env, activity, content)?;
    if let Wish::Capture(action) = &state.wish {
        capture::explain(env, activity, action)?;
    }
    state.show(env)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_have_names() {
        let label = |path: &str| Line::Folder(Place::Device(path.into())).label();
        assert_eq!(label(STORAGE), "Internal storage/");
        assert_eq!(label("/storage/emulated/0/Music"), "Music/");
        assert_eq!(Line::File(Place::Device("/storage/emulated/0/a.txt".into())).label(), "a.txt");
        assert_eq!(Line::Back.label(), "..");
    }
}
