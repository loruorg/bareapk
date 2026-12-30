//! `ISms`: sending of messages. The device has no mobile network, so each one fails as on a phone without a SIM card, and the
//! list of messages keeps it.

use bareapk_vm::{Env, Ref, Thrown};

use super::Context;
use super::provider::{FAILED_MESSAGE, messages};
use crate::java;

/// `SmsManager.RESULT_ERROR_NO_SERVICE`.
const NO_SERVICE: i32 = 4;

struct Sms;

fn answer(env: &Env, intent: Ref) -> Result<(), Thrown> {
    if intent.is_null() {
        return Ok(());
    }
    let sent = env.call::<()>(intent, "send", "(I)V", (NO_SERVICE,));
    // The app has canceled it.
    env.ignore(sent);
    Ok(())
}

impl Sms {
    #[allow(clippy::too_many_arguments)]
    fn text(
        &self,
        env: &Env,
        _subscription: i32,
        _package: Option<String>,
        _tag: Option<String>,
        to: String,
        _center: Option<String>,
        text: Option<String>,
        sent: Ref,
    ) -> Result<(), Thrown> {
        messages(env)?.sent(env, &to, text.as_deref().unwrap_or_default(), FAILED_MESSAGE)?;
        answer(env, sent)
    }

    #[allow(clippy::too_many_arguments)]
    fn parts(
        &self,
        env: &Env,
        _subscription: i32,
        _package: Option<String>,
        _tag: Option<String>,
        to: String,
        _center: Option<String>,
        parts: Ref,
        sent: Ref,
    ) -> Result<(), Thrown> {
        let mut text = String::new();
        java::for_each(env, parts, |part| {
            text += &java::string(env, part)?.unwrap_or_default();
            Ok(())
        })?;
        messages(env)?.sent(env, &to, &text, FAILED_MESSAGE)?;
        java::for_each(env, sent, |intent| answer(env, intent))
    }
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    context
        .service(Sms)
        .method("sendTextForSubscriber", Sms::text)
        .method("sendTextForSubscriberWithOptions", Sms::text)
        .method("sendMultipartTextForSubscriber", Sms::parts)
        .method("sendMultipartTextForSubscriberWithOptions", Sms::parts)
        // `SubscriptionManager.INVALID_SUBSCRIPTION_ID`.
        .method("getPreferredSmsSubscription", |_: &Sms, _: &Env| -1)
        .method("isSmsSimPickActivityNeeded", |_: &Sms, _: &Env, _subscription: i32| false)
        .method("isImsSmsSupportedForSubscriber", |_: &Sms, _: &Env, _subscription: i32| false)
        .build(env)
}
