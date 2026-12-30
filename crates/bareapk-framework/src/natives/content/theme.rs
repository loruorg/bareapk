//! `Resources.Theme` and the attributes of views.

use bareapk_apk::res::{Selected, Styled, Theme, kind, xml_attributes};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::asset_manager::Assets;
use super::xml::State;
use super::{STYLE_LEN, store_styles, store_value, style_indices, style_words, unsigned};

/// The Rust side of a `ResourcesImpl.ThemeImpl`. The lock of the assets is always taken before that of a theme.
struct Attributes(Mutex<Theme>);

type A = Peer<Assets>;
type T = Peer<Attributes>;

fn apply_style(env: &Env, assets: A, theme: T, style: i32, force: bool) {
    let done = theme.0.lock_after(&assets, |assets, theme| theme.apply(assets, style as u32, force));
    if done.is_none() {
        // The platform writes a line to the log and goes on.
        let text = format!("no style {:#010x} for a theme", style as u32);
        crate::session::session(env).log.write(
            env.vm().os().gettid() as u32,
            bareapk_control::LogLevel::Error,
            "AssetManager".into(),
            text,
        );
    }
}

/// Runs code with a theme and its assets.
trait LockAfter {
    fn lock_after<R>(
        &self,
        assets: &Assets,
        run: impl FnOnce(&mut bareapk_apk::res::AssetManager, &mut Theme) -> R,
    ) -> R;
}

impl LockAfter for Mutex<Theme> {
    fn lock_after<R>(
        &self,
        assets: &Assets,
        run: impl FnOnce(&mut bareapk_apk::res::AssetManager, &mut Theme) -> R,
    ) -> R {
        let mut assets = assets.0.lock();
        run(&mut assets, &mut self.lock())
    }
}

fn rebase(env: &Env, assets: A, theme: T, styles: Ref, force: Ref, count: i32) -> Result<(), Thrown> {
    let count = count.max(0) as usize;
    let mut list: Vec<(u32, bool)> = Vec::new();
    if count > 0 {
        let (styles, force) = (env.read_array::<i32>(styles)?, env.read_array::<bool>(force)?);
        list.extend(styles.iter().map(|s| *s as u32).zip(force).take(count));
    }
    theme.0.lock_after(&assets, |assets, theme| theme.rebase(assets, &list));
    Ok(())
}

fn copy(_: &Env, assets: A, theme: T, source_assets: A, source: T) {
    let from = source.0.lock().clone();
    if assets.raw() == source_assets.raw() {
        *theme.0.lock() = from;
        return;
    }
    // Two asset managers are locked in the order of their numbers, so two threads cannot wait for each other.
    let (first, second) = if assets.raw() < source_assets.raw() {
        (&assets, &source_assets)
    } else {
        (&source_assets, &assets)
    };
    let (first, second) = (first.0.lock(), second.0.lock());
    let (to, of) = if assets.raw() < source_assets.raw() { (&first, &second) } else { (&second, &first) };
    theme.0.lock().copy_from(to, &from, of);
}

fn attribute(env: &Env, assets: A, theme: T, id: i32, out: Ref, resolve: bool) -> Result<i32, Thrown> {
    let found: Option<Selected> = theme.0.lock_after(&assets, |assets, theme| {
        let mut value = theme.get(id as u32)?;
        if resolve {
            assets.resolve(&mut value)?;
        }
        Some(value)
    });
    found.map_or(Ok(-1), |value| store_value(env, &value, out))
}

/// The styles that a view gets its attributes from, for tools.
fn resolution_stack(
    env: &Env,
    assets: A,
    theme: T,
    xml_style: i32,
    default_attribute: i32,
    default_style: i32,
) -> Result<Ref, Thrown> {
    let stack: Vec<i32> = theme.0.lock_after(&assets, |assets, theme| {
        let named = if default_attribute == 0 { None } else { theme.get(default_attribute as u32) };
        let named = named.filter(|v| v.value.kind == kind::REFERENCE).map(|v| v.value.data);
        let default = named.unwrap_or(default_style as u32);
        let both = [assets.style_chain(xml_style as u32), assets.style_chain(default)];
        both.iter().flat_map(|chain| chain.iter()).map(|id| *id as i32).collect()
    });
    env.new_array_from(&stack)
}

/// Writes values to the addresses of two pinned arrays, which `TypedArray` gives in place of the arrays.
#[allow(clippy::too_many_arguments)] // The Java method has them.
fn apply_to_memory(
    env: &Env,
    assets: A,
    theme: T,
    default_attribute: i32,
    default_style: i32,
    parser: Option<Peer<State>>,
    attributes: Ref,
    values_at: i64,
    indices_at: i64,
) -> Result<(), Thrown> {
    let attributes = unsigned(env.read_array(attributes)?);
    let parser = parser.map(|p| p.0.lock().clone());
    let values: Vec<Styled> = theme.0.lock_after(&assets, |assets, theme| {
        let (attribute, style) = (default_attribute as u32, default_style as u32);
        theme.style_attributes(assets, parser.as_ref(), attribute, style, &attributes)
    });
    let indices = style_indices(&values);
    // SAFETY: `TypedArray.resize` made both arrays for as many attributes as `attributes` has, with room for `STYLE_LEN`
    // numbers each and one more index. They are arrays of the heap, which never move, and the caller holds them.
    unsafe {
        let out = values_at as *mut i32;
        for (n, value) in values.iter().enumerate() {
            out.add(n * STYLE_LEN).copy_from_nonoverlapping(style_words(value).as_ptr(), STYLE_LEN);
        }
        (indices_at as *mut i32).copy_from_nonoverlapping(indices.as_ptr(), indices.len());
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)] // The Java method has them.
fn resolve_attributes(
    env: &Env,
    assets: A,
    theme: T,
    default_attribute: i32,
    default_style: i32,
    given: Ref,
    attributes: Ref,
    out: Ref,
    indices: Ref,
) -> Result<bool, Thrown> {
    let attributes = unsigned(env.read_array(attributes)?);
    let given = if given.is_null() { Vec::new() } else { unsigned(env.read_array(given)?) };
    let values = theme.0.lock_after(&assets, |assets, theme| {
        theme.resolve_attributes(assets, default_attribute as u32, default_style as u32, &given, &attributes)
    });
    store_styles(env, &values, out, indices)
}

fn retrieve(
    env: &Env,
    assets: A,
    parser: Peer<State>,
    attributes: Ref,
    out: Ref,
    indices: Ref,
) -> Result<bool, Thrown> {
    let attributes = unsigned(env.read_array(attributes)?);
    let parser = parser.0.lock().clone();
    let values = xml_attributes(&mut assets.0.lock(), &parser, &attributes);
    store_styles(env, &values, out, indices)
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/content/res/AssetManager")
        .method("nativeThemeCreate", "(J)J", |env: &Env, _: A| Peer::new(env, Attributes(Mutex::default())))
        .method("nativeGetThemeFreeFunction", "()J", |env: &Env| Peer::<Attributes>::finalizer(env))
        .method("nativeThemeApplyStyle", "(JJIZ)V", apply_style)
        .method("nativeThemeRebase", "(JJ[I[ZI)V", rebase)
        .method("nativeThemeCopy", "(JJJJ)V", copy)
        .method("nativeThemeGetAttributeValue", "(JJILandroid/util/TypedValue;Z)I", attribute)
        .method("nativeThemeGetChangingConfigurations", "(J)I", |_: &Env, theme: T| {
            theme.0.lock().flags() as i32
        })
        .method(
            "nativeThemeDump",
            "(JJILjava/lang/String;Ljava/lang/String;)V",
            |_: &Env, _: A, _: T, _: i32, _: Option<String>, _: Option<String>| {},
        )
        .method("nativeAttributeResolutionStack", "(JJIII)[I", resolution_stack)
        .method("nativeApplyStyle", "(JJIIJ[IJJ)V", apply_to_memory)
        .method("nativeResolveAttrs", "(JJII[I[I[I[I)Z", resolve_attributes)
        .method("nativeRetrieveAttributes", "(JJ[I[I[I)Z", retrieve);
}
