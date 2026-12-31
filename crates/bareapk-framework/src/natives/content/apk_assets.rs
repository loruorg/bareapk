//! `ApkAssets`: one APK, table or folder with resources.

use std::sync::{Arc, OnceLock};

use bareapk_apk::res::{ApkAssets, Usage};
use bareapk_apk::zip::Archive;
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use bytes::Bytes;

use super::strings::Strings;
use super::xml::Block;
use crate::files;

const FORMAT_APK: i32 = 0;
const FORMAT_ARSC: i32 = 2;
const FORMAT_FOLDER: i32 = 3;

const SYSTEM: i32 = 1;
const DYNAMIC: i32 = 2;
const LOADER: i32 = 4;

/// The Rust side of an `ApkAssets`.
pub(super) struct Loaded {
    pub assets: Arc<ApkAssets>,
    name: String,
    /// The peer of its `StringBlock`.
    strings: OnceLock<i64>,
}

fn usage(flags: i32) -> Usage {
    Usage { system: flags & SYSTEM != 0, library: flags & DYNAMIC != 0, loader: flags & LOADER != 0 }
}

fn finish(env: &Env, assets: bareapk_apk::Result<ApkAssets>, name: String) -> Result<Peer<Loaded>, Thrown> {
    match assets {
        Ok(assets) => Ok(Peer::new(env, Loaded { assets: Arc::new(assets), name, strings: OnceLock::new() })),
        Err(error) => Err(env.throw_io(&format!("Failed to load asset path {name}: {error}"))),
    }
}

/// Files that the app gives by itself are not asked for yet.
fn note_provider(env: &Env, provider: Ref) {
    if !provider.is_null() {
        env.vm().note_missing("android.content.res.loader.AssetsProvider (files of a ResourcesLoader)");
    }
}

fn from_bytes(
    env: &Env,
    format: i32,
    data: Bytes,
    path: Option<String>,
    flags: i32,
) -> bareapk_apk::Result<ApkAssets> {
    // A compressed table is unpacked into a file, and the disk can take long.
    env.blocking(|| match format {
        FORMAT_APK => ApkAssets::from_archive(Archive::new(data)?, path, usage(flags)),
        FORMAT_ARSC => ApkAssets::from_table(data, usage(flags)),
        other => Err(bareapk_apk::Error::unsupported("asset format", other.to_string())),
    })
}

fn load(env: &Env, format: i32, path: String, flags: i32, provider: Ref) -> Result<Peer<Loaded>, Thrown> {
    note_provider(env, provider);
    if format == FORMAT_FOLDER {
        let opened = env.disk(|os| {
            os.host_path(&path)
                .map(|folder| ApkAssets::from_folder(&folder, Some(path.clone()), usage(flags)))
        });
        let opened = opened
            .ok_or_else(|| env.throw_io(&format!("Failed to load asset path {path}: it is not a folder")))?;
        return finish(env, opened, path);
    }
    let opened = env.disk(|os| {
        let file = os.host_path(&path).filter(|file| format == FORMAT_APK && file.is_file())?;
        Some(ApkAssets::open(file, Some(path.clone()), usage(flags)))
    });
    if let Some(opened) = opened {
        return finish(env, opened, path);
    }
    let data = env.disk(|os| files::map(os, &path));
    let data =
        data.map_err(|e| env.throw_io(&format!("Failed to load asset path {path}: {}", e.message())))?;
    finish(env, from_bytes(env, format, data, Some(path.clone()), flags), path)
}

fn load_fd(
    env: &Env,
    format: i32,
    descriptor: Ref,
    name: String,
    offset: i64,
    len: i64,
    flags: i32,
    provider: Ref,
) -> Result<Peer<Loaded>, Thrown> {
    note_provider(env, provider);
    let fd: i32 = env.field(descriptor, "descriptor")?;
    let os = env.vm().os();
    let read = || {
        let size = os.fstat(fd)?.size;
        let len = if len < 0 { size - offset } else { len.min(size - offset) };
        let mut data = vec![0; usize::try_from(len).unwrap_or(0)];
        let mut done = 0;
        while done < data.len() {
            match os.pread(fd, &mut data[done..], offset + done as i64)? {
                0 => break,
                n => done += n,
            }
        }
        data.truncate(done);
        Ok(data)
    };
    let data: bareapk_os::Result<Vec<u8>> = env.blocking(read);
    let data = data.map_err(|e| env.throw_io(&format!("Failed to load asset {name}: {}", e.message())))?;
    finish(env, from_bytes(env, format, data.into(), None, flags), name)
}

fn load_whole_fd(
    env: &Env,
    format: i32,
    descriptor: Ref,
    name: String,
    flags: i32,
    provider: Ref,
) -> Result<Peer<Loaded>, Thrown> {
    load_fd(env, format, descriptor, name, 0, -1, flags, provider)
}

fn load_empty(env: &Env, flags: i32, provider: Ref) -> Result<Peer<Loaded>, Thrown> {
    note_provider(env, provider);
    finish(env, Ok(ApkAssets::empty(usage(flags))), "<empty>".into())
}

fn destroy(env: &Env, loaded: Peer<Loaded>) {
    if let Some(strings) = loaded.strings.get() {
        env.free_peer(*strings);
    }
    loaded.free();
}

fn strings(env: &Env, loaded: Peer<Loaded>) -> i64 {
    let pool = || Strings(loaded.assets.table().pool.clone());
    *loaded.strings.get_or_init(|| Peer::new(env, pool()).raw())
}

fn open_xml(env: &Env, loaded: Peer<Loaded>, name: String) -> Result<Peer<Block>, Thrown> {
    let block = loaded.assets.open_file(&name).and_then(|asset| Block::new(asset.data, None));
    block.map(|b| Peer::new(env, b)).map_err(|e| super::io_error(env, &e, &name))
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/content/res/ApkAssets")
        .method("nativeLoad", "(ILjava/lang/String;ILandroid/content/res/loader/AssetsProvider;)J", load)
        .method("nativeLoadEmpty", "(ILandroid/content/res/loader/AssetsProvider;)J", load_empty)
        .method(
            "nativeLoadFd",
            "(ILjava/io/FileDescriptor;Ljava/lang/String;ILandroid/content/res/loader/AssetsProvider;)J",
            load_whole_fd,
        )
        .method(
            "nativeLoadFdOffsets",
            "(ILjava/io/FileDescriptor;Ljava/lang/String;JJILandroid/content/res/loader/AssetsProvider;)J",
            load_fd,
        )
        .method("nativeDestroy", "(J)V", destroy)
        .method("nativeGetAssetPath", "(J)Ljava/lang/String;", |_: &Env, l: Peer<Loaded>| {
            l.assets.path().map(str::to_owned)
        })
        .method("nativeGetDebugName", "(J)Ljava/lang/String;", |_: &Env, l: Peer<Loaded>| l.name.clone())
        .method("nativeGetStringBlock", "(J)J", strings)
        .method("nativeIsUpToDate", "(J)Z", |_: &Env, _: Peer<Loaded>| true)
        .method("nativeOpenXml", "(JLjava/lang/String;)J", open_xml)
        .method("nativeDefinesOverlayable", "(J)Z", |_: &Env, _: Peer<Loaded>| false)
        .method(
            "nativeGetOverlayableInfo",
            "(JLjava/lang/String;)Landroid/content/om/OverlayableInfo;",
            |_: &Env, _: Peer<Loaded>, _: String| Ref::NULL,
        );
}
