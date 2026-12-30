//! The first tag of an XML file of the app, whose attributes have the names of a set of the platform.

use bareapk_vm::{Env, Ref, Thrown};

use super::bound;
use crate::java;

const SETS: &str = "com/android/internal/R$styleable";
/// `XmlPullParser.START_TAG` and `END_DOCUMENT`.
const START: i32 = 2;
const END: i32 = 1;

pub(crate) struct Tag<'a> {
    env: &'a Env,
    /// `TypedArray`.
    values: Ref,
    set: &'static str,
}

/// Reads the tag of a resource, for example with the set `SyncAdapter`.
pub(crate) fn read<T>(
    env: &Env,
    xml: i32,
    set: &'static str,
    run: impl FnOnce(&Tag<'_>) -> Result<T, Thrown>,
) -> Result<T, Thrown> {
    let app = bound::application(env)?;
    let resources: Ref = env.call(app, "getResources", "()Landroid/content/res/Resources;", ())?;
    let types = "(I)Landroid/content/res/XmlResourceParser;";
    let parser: Ref = env.call(resources, "getXml", types, (xml,))?;
    while ![START, END].contains(&env.call(parser, "next", "()I", ())?) {}
    let names: Ref = env.static_field(SETS, set)?;
    let types = "(Landroid/util/AttributeSet;[I)Landroid/content/res/TypedArray;";
    let values: Ref = env.call(resources, "obtainAttributes", types, (parser, names))?;
    let out = run(&Tag { env, values, set })?;
    env.call::<()>(values, "recycle", "()V", ())?;
    Ok(out)
}

impl Tag<'_> {
    fn index(&self, name: &str) -> Result<i32, Thrown> {
        self.env.static_field(SETS, &format!("{}_{name}", self.set))
    }

    pub fn text(&self, name: &str) -> Result<Option<String>, Thrown> {
        let index = self.index(name)?;
        java::string(self.env, self.env.call(self.values, "getString", "(I)Ljava/lang/String;", (index,))?)
    }

    /// The number of a resource, or 0.
    pub fn resource(&self, name: &str) -> Result<i32, Thrown> {
        self.env.call(self.values, "getResourceId", "(II)I", (self.index(name)?, 0))
    }

    pub fn flag(&self, name: &str, default: bool) -> Result<bool, Thrown> {
        self.env.call(self.values, "getBoolean", "(IZ)Z", (self.index(name)?, default))
    }
}
