//! The question for the PIN of the device, and the page in the settings that gives it one.

use std::collections::HashMap;
use std::sync::Arc;

use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use super::form;
use super::ui::{self, Answer, Dialog};
use crate::services::at_first;
use crate::services::auth::{self, End};
use crate::services::lock::{self, Try, lock};

/// `KeyguardManager.createConfirmDeviceCredentialIntent` makes an intent with this.
pub(super) const CONFIRM: &str = "android.app.action.CONFIRM_DEVICE_CREDENTIAL";
/// The extra with the number of a question of `BiometricPrompt`.
pub(super) const NUMBER: &str = "number";
/// `InputType.TYPE_CLASS_NUMBER` with `TYPE_NUMBER_VARIATION_PASSWORD`.
const PIN: i32 = 0x12;

/// The screens with questions of `BiometricPrompt` in this process, by the number of the question.
#[derive(Default)]
struct Prompts(Mutex<HashMap<i64, Global>>);

/// The app does not want to know any more.
pub(super) fn close(env: &Env, number: i64) -> Result<(), Thrown> {
    let screen = env.vm().extension::<Prompts>().0.lock().remove(&number);
    screen.map_or(Ok(()), |screen| env.call(screen.get(env), "finish", "()V", ()))
}

/// Who wants to know.
#[derive(Clone, Copy)]
enum Asker {
    /// A question with this number.
    Prompt(i64),
    /// The app reads the result of the screen.
    Result,
}

impl Asker {
    fn end(&self, env: &Env, screen: Ref, end: End) -> Result<(), Thrown> {
        match self {
            Self::Prompt(number) => {
                env.vm().extension::<Prompts>().0.lock().remove(number);
                at_first(env, |env| auth::end(env, *number, end))?;
                ui::finish(env, screen, Ref::NULL)
            }
            Self::Result if end == End::Proved => {
                ui::finish(env, screen, env.new_object("android/content/Intent", "()V", ())?)
            }
            Self::Result => ui::finish(env, screen, Ref::NULL),
        }
    }
}

/// What happens after the question, on its screen. It hears if the PIN was right.
type Proof = Arc<dyn Fn(&Env, Ref, bool) -> Result<(), Thrown> + Send + Sync>;

/// Shows a dialog with fields for a PIN, and gives their texts to `done`, or None when the person leaves.
fn ask(
    env: &Env,
    screen: Ref,
    title: &str,
    message: &str,
    labels: &[&str],
    done: impl Fn(&Env, Ref, Option<Vec<String>>) -> Result<(), Thrown> + Send + Sync + 'static,
) -> Result<(), Thrown> {
    let context = ui::in_dialog(env, screen)?;
    let column = ui::column(env, context)?;
    let fields: Result<Vec<_>, Thrown> =
        labels.iter().map(|label| form::field(env, context, column, (label, "", PIN))).collect();
    let (fields, activity) = (fields?, env.global(screen));
    // As far from the edge as the title.
    let side = ui::dp(env, screen, 12)?;
    env.call::<()>(column, "setPadding", "(IIII)V", (side, 0, side, 0))?;
    let dialog = Dialog {
        title,
        message: Some(message).filter(|message| !message.is_empty()),
        view: Some(column),
        last_field: fields.last().map(|field| field.get(env)),
        yes: Some("OK"),
        no: Some("Cancel"),
        ..Dialog::default()
    };
    ui::dialog(env, screen, &dialog, move |env, answer| {
        let given = if answer == Answer::Yes {
            let texts: Result<Vec<_>, Thrown> = fields.iter().map(|field| form::value(env, field)).collect();
            Some(texts?)
        } else {
            None
        };
        done(env, activity.get(env), given)
    })
}

/// Asks for the PIN until it is right or the person leaves.
fn prove(env: &Env, screen: Ref, title: String, text: String, note: &str, done: Proof) -> Result<(), Thrown> {
    let message = [&*text, note].into_iter().filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n\n");
    let shown = title.clone();
    ask(env, screen, &shown, &message, &["PIN"], move |env, screen, given| {
        let Some([pin]) = given.as_deref() else { return done(env, screen, false) };
        let (lock, now) = (lock(env), lock::since_start(env));
        let note = match env.blocking(|| lock.check(pin, now)) {
            Try::Right => return done(env, screen, true),
            Try::Wrong => "Wrong PIN. Try again.".to_owned(),
            Try::Wait(seconds) => format!("Too many wrong tries. Try again in {seconds} seconds."),
        };
        prove(env, screen, title.clone(), text.clone(), &note, done.clone())
    })
}

pub(super) fn open(env: &Env, screen: Ref) -> Result<(), Thrown> {
    let intent = ui::intent(env, screen)?;
    let number: i64 =
        env.call(intent, "getLongExtra", "(Ljava/lang/String;J)J", (env.new_string(NUMBER)?, 0i64))?;
    let (asker, title, text) = if number == 0 {
        let title = ui::text_extra(env, intent, "android.app.extra.TITLE")?;
        let text = ui::text_extra(env, intent, "android.app.extra.DESCRIPTION")?;
        (Asker::Result, title, text.unwrap_or_default())
    } else {
        // The app can have canceled it already.
        env.vm().extension::<Prompts>().0.lock().insert(number, env.global(screen));
        let Some((title, text)) = at_first(env, |env| Ok(auth::words(env, number)))? else {
            return close(env, number);
        };
        (Asker::Prompt(number), title, text)
    };
    if !lock(env).is_set() {
        return asker.end(env, screen, End::Left);
    }
    let title =
        title.filter(|title| !title.is_empty()).unwrap_or_else(|| "Enter the PIN of this device".to_owned());
    let done = move |env: &Env, screen: Ref, is_proved: bool| {
        asker.end(env, screen, if is_proved { End::Proved } else { End::Left })
    };
    prove(env, screen, title, text, "", Arc::new(done))
}

/// Asks for a new PIN, twice, until both are the same.
fn choose(env: &Env, screen: Ref, note: &'static str) -> Result<(), Thrown> {
    ask(env, screen, "New PIN", note, &["4 to 16 digits", "The same again"], |env, screen, given| {
        let Some([first, second]) = given.as_deref() else { return Ok(()) };
        if !lock::is_good(first) {
            return choose(env, screen, "A PIN has 4 to 16 digits.");
        }
        if first != second {
            return choose(env, screen, "The two are not the same.");
        }
        let (lock, os) = (lock(env), env.vm().os().clone());
        env.blocking(|| lock.set(first, |bytes| os.getrandom(bytes)));
        show(env, screen)
    })
}

/// The page in the settings.
pub(super) fn show(env: &Env, screen: Ref) -> Result<(), Thrown> {
    ui::set_title(env, screen, "Screen lock")?;
    let content = ui::column(env, screen)?;
    let text = if lock(env).is_set() {
        "This device has a PIN. Apps can ask for it, and their keys can wait for it."
    } else {
        "This device has no PIN. With one, apps can ask for it, and their keys can wait for it."
    };
    ui::add(env, content, ui::paragraph(env, screen, text)?)?;
    let button = |label: &str, run: fn(&Env, Ref) -> Result<(), Thrown>| {
        let activity = env.global(screen);
        ui::add(env, content, ui::button(env, screen, label, move |env| run(env, activity.get(env)))?)
    };
    if lock(env).is_set() {
        button("Change the PIN", |env, screen| {
            after_proof(env, screen, "", |env, screen| choose(env, screen, ""))
        })?;
        button("Remove the PIN", |env, screen| {
            after_proof(env, screen, "Keys of apps that need the PIN are deleted.", |env, screen| {
                lock::remove(env)?;
                show(env, screen)
            })
        })?;
    } else {
        button("Set a PIN", |env, screen| choose(env, screen, ""))?;
    }
    ui::show(env, screen, content)
}

fn after_proof(
    env: &Env,
    screen: Ref,
    text: &str,
    then: fn(&Env, Ref) -> Result<(), Thrown>,
) -> Result<(), Thrown> {
    let done = move |env: &Env, screen: Ref, is_proved: bool| {
        if is_proved { then(env, screen) } else { Ok(()) }
    };
    prove(env, screen, "Enter the PIN of this device".to_owned(), text.to_owned(), "", Arc::new(done))
}

/// If a page of the settings is about the screen lock.
pub(super) fn is_page(action: &str) -> bool {
    ["SECURITY_SETTINGS", "SET_NEW_PASSWORD", "BIOMETRIC_ENROLL", "FINGERPRINT_ENROLL"]
        .iter()
        .any(|end| action.ends_with(end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_about_the_lock() {
        assert!(
            is_page("android.settings.SECURITY_SETTINGS") && is_page("android.app.action.SET_NEW_PASSWORD")
        );
        assert!(!is_page("android.settings.SETTINGS"));
    }
}
