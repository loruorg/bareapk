//! The file of the profile with the shortcuts that an app has made. A phone keeps them until the app removes them.

use std::path::PathBuf;
use std::sync::Arc;

use bareapk_vm::{Env, Global, Ref, Thrown, Vm};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};

use super::order::Place;
use super::{INFO, List, Shortcut, Shortcuts, WITHOUT_ICON, clone, known};
use crate::java;
use crate::natives::os::looper;
use crate::session::Session;

const FILE: &str = "shortcuts.json";
const ICON: &str = "android/graphics/drawable/Icon";
const FACTORY: &str = "android/graphics/BitmapFactory";
/// `Icon.TYPE_BITMAP` and `TYPE_ADAPTIVE_BITMAP`.
const BITMAP: i32 = 1;
const ADAPTIVE_BITMAP: i32 = 5;

/// The picture of a shortcut.
#[derive(Clone)]
pub(super) enum Picture {
    None,
    /// `Icon`.
    Object(Arc<Global>),
    /// A PNG from the file, which nobody has looked at yet.
    Png {
        bytes: Arc<[u8]>,
        is_adaptive: bool,
    },
}

#[derive(Default, Serialize, Deserialize)]
struct Content {
    /// The build of the platform that wrote the objects. Another one can have other fields.
    platform: String,
    shortcuts: Vec<Item>,
}

/// Bytes are in Base64.
#[derive(Serialize, Deserialize)]
struct Item {
    package: String,
    id: String,
    activity: String,
    rank: i32,
    /// `ShortcutInfo` in a `Parcel`.
    info: String,
    /// `Icon` in a `Parcel`, when it is not a picture of the app.
    icon: Option<String>,
    png: Option<String>,
    #[serde(default)]
    is_adaptive: bool,
}

fn file(session: &Session) -> PathBuf {
    session.options.profile.join(FILE)
}

fn platform(env: &Env) -> Result<String, Thrown> {
    env.string(env.static_field("android/os/Build", "FINGERPRINT")?)
}

impl Picture {
    /// The `Icon`, or null.
    pub fn object(&self, env: &Env) -> Result<Ref, Thrown> {
        let (bytes, is_adaptive) = match self {
            Self::None => return Ok(Ref::NULL),
            Self::Object(icon) => return Ok(icon.get(env)),
            Self::Png { bytes, is_adaptive } => (bytes, *is_adaptive),
        };
        let array = env.new_array_from::<i8>(bytemuck::cast_slice(bytes))?;
        let types = "([BII)Landroid/graphics/Bitmap;";
        let bitmap: Ref =
            env.call_static(FACTORY, "decodeByteArray", types, (array, 0, bytes.len() as i32))?;
        if bitmap.is_null() {
            return Ok(Ref::NULL);
        }
        let name = if is_adaptive { "createWithAdaptiveBitmap" } else { "createWithBitmap" };
        env.call_static(ICON, name, &format!("(Landroid/graphics/Bitmap;)L{ICON};"), (bitmap,))
    }

    fn write(&self, env: &Env, item: &mut Item) -> Result<(), Thrown> {
        let icon = match self {
            Self::None => return Ok(()),
            Self::Png { bytes, is_adaptive } => {
                (item.png, item.is_adaptive) = (Some(STANDARD.encode(bytes)), *is_adaptive);
                return Ok(());
            }
            Self::Object(icon) => icon.get(env),
        };
        let kind: i32 = env.call(icon, "getType", "()I", ())?;
        if kind == BITMAP || kind == ADAPTIVE_BITMAP {
            let bitmap: Ref = env.call(icon, "getBitmap", "()Landroid/graphics/Bitmap;", ())?;
            let stream = env.new_object("java/io/ByteArrayOutputStream", "()V", ())?;
            let format: Ref = env.static_field("android/graphics/Bitmap$CompressFormat", "PNG")?;
            let types = "(Landroid/graphics/Bitmap$CompressFormat;ILjava/io/OutputStream;)Z";
            env.call::<bool>(bitmap, "compress", types, (format, 100, stream))?;
            let bytes: Ref = env.call(stream, "toByteArray", "()[B", ())?;
            let bytes = env.read_array::<i8>(bytes)?;
            item.png = Some(STANDARD.encode(bytemuck::cast_slice::<i8, u8>(&bytes)));
            item.is_adaptive = kind == ADAPTIVE_BITMAP;
        } else {
            item.icon = Some(STANDARD.encode(java::to_parcel(env, icon)?));
        }
        Ok(())
    }
}

/// What the file has of a package. One that cannot be read has nothing.
pub(super) fn read(env: &Env, session: &Session, package: &str) -> Vec<Shortcut> {
    let text = std::fs::read(file(session)).unwrap_or_default();
    let content: Content = serde_json::from_slice(&text).unwrap_or_default();
    if content.shortcuts.is_empty() {
        return Vec::new();
    }
    let own = content.shortcuts.into_iter().filter(|item| item.package == package);
    let read = || {
        if platform(env)? != content.platform {
            return Ok(Vec::new());
        }
        own.map(|item| shortcut(env, item)).filter_map(Result::transpose).collect::<Result<_, Thrown>>()
    };
    read().unwrap_or_else(|thrown| {
        session.log_error("ShortcutService", &env.describe(env.catch(thrown)));
        Vec::new()
    })
}

fn shortcut(env: &Env, item: Item) -> Result<Option<Shortcut>, Thrown> {
    let decode = |text: &String| STANDARD.decode(text).ok();
    let Some(info) = decode(&item.info) else { return Ok(None) };
    let info = java::from_parcel(env, INFO, &info)?;
    let icon = if let Some(bytes) = item.png.as_ref().and_then(decode) {
        Picture::Png { bytes: bytes.into(), is_adaptive: item.is_adaptive }
    } else if let Some(bytes) = item.icon.as_ref().and_then(decode) {
        Picture::Object(Arc::new(env.global(java::from_parcel(env, ICON, &bytes)?)))
    } else {
        Picture::None
    };
    Ok(Some(Shortcut {
        id: item.id,
        activity: item.activity,
        is_fixed: false,
        place: Place::kept(item.rank),
        info: Arc::new(env.global(info)),
        icon,
    }))
}

/// Writes the shortcuts on the main thread, if the app has changed them. Their pictures need time, so this is for an app that
/// rests.
pub(crate) fn save_later(vm: &Vm) {
    if let Some(own) = known(vm).filter(|own| own.state.lock().is_changed)
        && let Some(main) = looper::main(vm)
    {
        main.post(move |env| {
            // Whoever has the lock writes the same.
            if let Some(_turn) = own.file.try_lock() {
                own.save(env);
            }
            Ok(())
        });
    }
}

/// The same at once, at the end of a process. The calling thread is none of the runtime.
pub(crate) fn save(vm: &Arc<Vm>) {
    let Some(own) = known(vm) else { return };
    let _turn = own.file.lock();
    if own.state.lock().is_changed
        && !vm.is_over()
        // Without a thread the file stays as it is, and the app makes its shortcuts again.
        && let Ok(env) = vm.attach_java("shortcuts", true)
    {
        own.save(&env);
    }
}

impl Shortcuts {
    /// The caller has the lock of the file.
    fn save(&self, env: &Env) {
        let lists: Vec<List> = {
            let mut state = self.state.lock();
            if !std::mem::take(&mut state.is_changed) {
                return;
            }
            let copy = |l: &List| List { package: l.package.clone(), items: l.items.clone() };
            state.lists.iter().map(copy).collect()
        };
        if let Err(thrown) = self.write(env, lists) {
            self.session.log_error("ShortcutService", &env.describe(env.catch(thrown)));
        }
    }

    fn write(&self, env: &Env, lists: Vec<List>) -> Result<(), Thrown> {
        let mut content = Content { platform: platform(env)?, shortcuts: Vec::new() };
        for list in &lists {
            for shortcut in list.items.iter().filter(|i| !i.is_fixed) {
                let info = clone(env, shortcut.info.get(env), WITHOUT_ICON)?;
                // A person can have a picture, which only a `Parcel` between processes can carry.
                env.set_field(info, "mPersons", Ref::NULL)?;
                let mut item = Item {
                    package: list.package.clone(),
                    id: shortcut.id.clone(),
                    activity: shortcut.activity.clone(),
                    rank: shortcut.place.rank,
                    info: STANDARD.encode(java::to_parcel(env, info)?),
                    icon: None,
                    png: None,
                    is_adaptive: false,
                };
                shortcut.icon.write(env, &mut item)?;
                content.shortcuts.push(item);
            }
        }
        let text = serde_json::to_vec(&content).unwrap_or_default();
        let path = file(&self.session);
        if let Err(e) = env.blocking(|| std::fs::write(path, text)) {
            self.session.log_error("ShortcutService", &format!("cannot write {FILE}: {e}"));
        }
        Ok(())
    }
}
