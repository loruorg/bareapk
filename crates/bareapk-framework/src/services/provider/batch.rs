//! A `ContentProvider` for `ContentProviderOperation.apply`. It hands everything to the `ContentResolver`, which finds the
//! provider that the address names.

use std::sync::Arc;

use bareapk_vm::{ClassSpec, Env, Invocation, Ref, Thrown, Value};

const CLASS: &str = "com/android/internal/service/batch_provider";
const PROVIDER: &str = "android/content/ContentProvider";
const RESOLVER: &str = "android/content/ContentResolver";

/// The `ContentResolver` of the app, or null before it has begun.
pub(super) fn resolver(env: &Env) -> Result<Ref, Thrown> {
    let types = "()Landroid/app/Application;";
    let app: Ref = env.call_static("android/app/ActivityThread", "currentApplication", types, ())?;
    if app.is_null() {
        return Ok(Ref::NULL);
    }
    env.call(app, "getContentResolver", "()Landroid/content/ContentResolver;", ())
}

/// Calls the method of `ContentResolver` with the name and the types of the one that was called.
fn hand_on(env: &Env, call: &Invocation<'_>) -> Result<Value, Thrown> {
    let method = call.method();
    let name = method.name();
    if name == "onCreate" {
        return Ok(Value::Boolean(true));
    }
    let to = env.find_class(RESOLVER)?;
    let own = env.method(to, &name, &method.descriptor())?;
    let resolver = resolver(env)?;
    let object = |i: usize| call.get::<Ref>(env, i);
    Ok(match (&*name, call.len()) {
        ("insert", _) => Value::Ref(env.invoke(own, resolver, (object(0)?, object(1)?))?),
        ("update", _) => {
            Value::Int(env.invoke(own, resolver, (object(0)?, object(1)?, object(2)?, object(3)?))?)
        }
        ("delete", _) => Value::Int(env.invoke(own, resolver, (object(0)?, object(1)?, object(2)?))?),
        ("getType", _) => Value::Ref(env.invoke(own, resolver, (object(0)?,))?),
        _ => {
            let arguments = (object(0)?, object(1)?, object(2)?, object(3)?, object(4)?);
            Value::Ref(env.invoke(own, resolver, arguments)?)
        }
    })
}

/// The object. It has no state, so each batch can have its own.
pub(super) fn provider(env: &Env) -> Result<Ref, Thrown> {
    const METHODS: [(&str, &str); 6] = [
        ("onCreate", "()Z"),
        (
            "query",
            "(Landroid/net/Uri;[Ljava/lang/String;Ljava/lang/String;[Ljava/lang/String;Ljava/lang/String;)\
             Landroid/database/Cursor;",
        ),
        ("getType", "(Landroid/net/Uri;)Ljava/lang/String;"),
        ("insert", "(Landroid/net/Uri;Landroid/content/ContentValues;)Landroid/net/Uri;"),
        ("delete", "(Landroid/net/Uri;Ljava/lang/String;[Ljava/lang/String;)I"),
        (
            "update",
            "(Landroid/net/Uri;Landroid/content/ContentValues;Ljava/lang/String;[Ljava/lang/String;)I",
        ),
    ];
    if let Err(thrown) = env.find_class(CLASS) {
        env.catch(thrown);
        let spec = ClassSpec {
            name: CLASS,
            superclass: PROVIDER,
            interfaces: &[],
            constructor_of: PROVIDER,
            has_peer: false,
        };
        let made = env.make_subclass(&spec, &METHODS, Arc::new(hand_on)).map(|_| ());
        if let Err(thrown) = made {
            // Another thread was faster if the class is there now.
            env.catch(thrown);
            env.find_class(CLASS)?;
        }
    }
    env.new_object(CLASS, "()V", ())
}
