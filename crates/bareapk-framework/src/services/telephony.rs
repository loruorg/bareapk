//! `ITelephony`, `ISub`, `IPhoneSubInfo` and `ITelephonyRegistry`: the SIM card and the mobile network of the phone. A phone that
//! nobody has described has neither.

mod carriers;
mod cells;

use std::sync::Arc;

use bareapk_control::Phone;
use bareapk_control::phone::{Change, MobileType, NetworkKind, Sim, SimState};
use bareapk_os::Os;
use bareapk_vm::{Env, Global, Ref, Service, Thrown};
use parking_lot::Mutex;

use super::{Context, needs};
use crate::device::Device;
use crate::java;
use crate::phone::{network, place};
use crate::session::{Session, session};

/// The number of the only card, and "there is none" for it and for places of cards.
const CARD: i32 = 1;
const NO_CARD: i32 = -1;
/// `TelephonyManager.DATA_DISCONNECTED` and `DATA_CONNECTED`.
const NO_DATA: i32 = 0;
const DATA: i32 = 2;

type S = Arc<Session>;

/// What a phone says about its card. Somebody who names an operator has put one in.
fn state_of(sim: &Sim) -> SimState {
    let has_card =
        sim.operator.is_some() || sim.imsi.is_some() || sim.iccid.is_some() || sim.number.is_some();
    sim.state.unwrap_or(if has_card { SimState::Ready } else { SimState::Absent })
}

fn slots_of(phone: &Phone) -> i32 {
    let sim = &phone.sim;
    let named = sim.imei.as_ref().map_or(0, Vec::len) as i32;
    let needed =
        i32::from(state_of(sim) != SimState::Absent || phone.network.kind == Some(NetworkKind::Mobile));
    sim.slots.map_or(named.max(needed), i32::from)
}

/// If the phone can have a mobile network.
pub(crate) fn has_modem_in(phone: &Phone) -> bool {
    slots_of(phone) > 0
}

pub(crate) fn has_modem(device: &Device) -> bool {
    has_modem_in(&device.phone())
}

fn has_card(device: &Device) -> bool {
    state_of(&device.phone().sim) != SimState::Absent
}

/// The number of the card, with which messages and calls name it.
pub(crate) fn card_of(device: &Device) -> Option<i32> {
    has_card(device).then_some(CARD)
}

fn is_ready(device: &Device) -> bool {
    state_of(&device.phone().sim) == SimState::Ready
}

/// If the phone has found its mobile network. The data can go over a Wi-Fi all the same.
fn is_registered(device: &Device) -> bool {
    is_ready(device) && !network::is_airplane(device)
}

/// `TelephonyManager.NETWORK_TYPE_*` and its name.
fn type_of(kind: Option<MobileType>) -> (i32, &'static str) {
    match kind {
        Some(MobileType::G2) => (2, "EDGE"),
        Some(MobileType::G3) => (10, "HSPA"),
        Some(MobileType::G5) => (20, "NR"),
        Some(MobileType::Lte) | None => (13, "LTE"),
    }
}

pub(crate) fn network_type(device: &Device) -> (i32, &'static str) {
    type_of(device.phone().network.mobile.kind)
}

/// The operator whose network the phone uses: that of the tower, and else that of the card.
fn operator(phone: &Phone) -> String {
    let cell = &phone.network.mobile.cell;
    match (&cell.mcc, &cell.mnc) {
        (Some(mcc), Some(mnc)) => format!("{mcc}{mnc}"),
        _ => phone.sim.operator.clone().unwrap_or_default(),
    }
}

/// The name of that operator. A tower of another one has no name here.
fn operator_name(phone: &Phone) -> String {
    let is_own = phone.sim.operator.as_ref().is_none_or(|own| *own == operator(phone));
    phone.sim.operator_name.clone().filter(|_| is_own).unwrap_or_default()
}

/// The operator of the card in the list of Android.
fn carrier(phone: &Phone) -> Option<carriers::Found> {
    let sim = &phone.sim;
    let operator = sim.operator.as_deref().filter(|_| state_of(sim) == SimState::Ready)?;
    let network = Some(operator_name(phone)).filter(|name| !name.is_empty());
    carriers::find(&carriers::Card {
        operator,
        imsi: sim.imsi.as_deref(),
        number: sim.iccid.as_deref(),
        name: sim.operator_name.as_deref().unwrap_or_default(),
        network: network.as_deref(),
    })
}

/// The card with each value that an app can see.
pub(crate) fn seen(device: &Device) -> Sim {
    let phone = device.phone();
    // Android counts one modem as long as nobody says that there is none.
    let slots = slots_of(&phone).max(i32::from(phone.sim.slots.is_none())) as u8;
    let state = state_of(&phone.sim);
    Sim { state: Some(state), slots: Some(slots), ..phone.sim.clone() }
}

/// The properties with which the telephone part of the system tells the others about the card and the network.
pub(crate) fn properties(phone: &Phone) -> Vec<(&'static str, String)> {
    let slots = slots_of(phone);
    if slots == 0 {
        return Vec::new();
    }
    let (sim, state) = (&phone.sim, state_of(&phone.sim));
    let is_airplane = phone.network.is_airplane.unwrap_or_default();
    let is_registered = state == SimState::Ready && !is_airplane;
    // One value for each place of a card. The second place is empty.
    let each =
        |first: &str, other: &str| if slots > 1 { format!("{first},{other}") } else { first.to_owned() };
    let own = |value: &Option<String>| {
        let value = value.as_deref().filter(|_| state == SimState::Ready);
        each(value.unwrap_or_default(), "")
    };
    let here = |value: &str| each(if is_registered { value } else { "" }, "");
    let (_, kind) = type_of(phone.network.mobile.kind);
    let is_roaming = phone.network.mobile.is_roaming.unwrap_or_default();
    let card = match state {
        SimState::Ready => "LOADED",
        SimState::Absent => "ABSENT",
        SimState::PinRequired => "PIN_REQUIRED",
    };
    let mut all = vec![
        ("gsm.sim.state", each(card, "ABSENT")),
        ("gsm.sim.operator.numeric", own(&sim.operator)),
        ("gsm.sim.operator.alpha", own(&sim.operator_name)),
        ("gsm.sim.operator.iso-country", own(&sim.country)),
        ("gsm.operator.numeric", here(&operator(phone))),
        ("gsm.operator.alpha", here(&operator_name(phone))),
        ("gsm.operator.iso-country", here(sim.country.as_deref().unwrap_or_default())),
        ("gsm.operator.isroaming", each(if is_registered && is_roaming { "true" } else { "false" }, "false")),
        ("gsm.network.type", each(if is_registered { kind } else { "Unknown" }, "Unknown")),
        // `PHONE_TYPE_GSM`.
        ("gsm.current.phone-type", each("1", "1")),
    ];
    if slots > 1 {
        all.push(("persist.radio.multisim.config", "dsds".to_owned()));
    }
    all
}

/// Writes these properties. A value that is there no more becomes empty, because a property cannot go away.
pub(crate) fn write_properties(os: &Os, before: &Phone, now: &Phone) {
    let new = properties(now);
    let is_gone = |name: &str| new.iter().all(|(own, _)| *own != name);
    let gone = properties(before).into_iter().map(|(name, _)| name).filter(|name| is_gone(name));
    let gone: Vec<(&str, String)> = gone.map(|name| (name, String::new())).collect();
    for (name, value) in gone.into_iter().chain(new) {
        // All names and lengths are those of a phone.
        let _ = os.set_property(name, &value);
    }
}

/// Refuses an app that may not read the state of the phone, as a phone with a card does.
fn check(env: &Env, session: &Session, any: &[&str]) -> Result<(), Thrown> {
    if has_modem(&session.device) { needs::check(env, session, any) } else { Ok(()) }
}

const STATE: [&str; 1] = ["READ_PHONE_STATE"];
/// Each app that asks for it in its manifest has the first one.
const KIND: [&str; 2] = ["READ_BASIC_PHONE_STATE", "READ_PHONE_STATE"];
const NUMBER: [&str; 2] = ["READ_PHONE_NUMBERS", "READ_SMS"];

/// Numbers that tell phones and cards apart. Since Android 10 only parts of the system may read them, and an older app gets
/// nothing.
fn identifier(env: &Env, session: &Session, name: &str) -> Result<Ref, Thrown> {
    const Q: i32 = 29;
    if !has_modem(&session.device) {
        return Ok(Ref::NULL);
    }
    if session.app.manifest.target_sdk >= Q {
        let uid = env.vm().os().getuid();
        let text =
            format!("{name}: The user {uid} does not meet the requirements to access device identifiers.");
        return Err(env.throw("java/lang/SecurityException", &text));
    }
    needs::check(env, session, &STATE).map(|()| Ref::NULL)
}

fn number(env: &Env, session: &Session) -> Result<Option<String>, Thrown> {
    check(env, session, &NUMBER)?;
    Ok(session.device.phone().sim.number.clone().filter(|_| is_ready(&session.device)))
}

/// `SubscriptionInfo` of the card.
fn card(env: &Env, session: &Session) -> Result<Ref, Thrown> {
    const CLASS: &str = "android/telephony/SubscriptionInfo$Builder";
    let phone = session.device.phone();
    let sim = &phone.sim;
    let out = env.new_object(CLASS, "()V", ())?;
    let number =
        |name: &str, value: i32| env.call::<Ref>(out, name, &format!("(I)L{CLASS};"), (value,)).map(drop);
    let text = |name: &str, kind: &str, value: &str| {
        let types = format!("(Ljava/lang/{kind};)L{CLASS};");
        env.call::<Ref>(out, name, &types, (env.new_string(value)?,)).map(drop)
    };
    number("setId", CARD)?;
    number("setSimSlotIndex", 0)?;
    number("setPortIndex", 0)?;
    number("setCarrierId", carrier(&phone).map_or(NO_CARD, |found| found.own.id))?;
    let name = sim.operator_name.as_deref().unwrap_or_default();
    text("setDisplayName", "CharSequence", name)?;
    text("setCarrierName", "CharSequence", &operator_name(&phone))?;
    text("setCountryIso", "String", sim.country.as_deref().unwrap_or_default())?;
    // The number of the card stays empty for all but parts of the system.
    text("setIccId", "String", "")?;
    if let Some((mcc, mnc)) = sim.operator.as_deref().and_then(|operator| operator.split_at_checked(3)) {
        text("setMcc", "String", mcc)?;
        text("setMnc", "String", mnc)?;
    }
    let may_read = NUMBER.iter().any(|name| session.may(&format!("android.permission.{name}")));
    text("setNumber", "String", sim.number.as_deref().filter(|_| may_read).unwrap_or_default())?;
    number("setDataRoaming", 0)?;
    env.call(out, "build", "()Landroid/telephony/SubscriptionInfo;", ())
}

fn cards(s: &S, env: &Env) -> Result<Ref, Thrown> {
    check(env, s, &STATE)?;
    java::list(env, has_card(&s.device).then_some(()), |()| card(env, s))
}

/// `ServiceState`: whether the phone has found its network.
fn service_state(env: &Env, session: &Session) -> Result<Ref, Thrown> {
    let device = &session.device;
    let out = env.new_object("android/telephony/ServiceState", "()V", ())?;
    if network::is_airplane(device) {
        env.call::<()>(out, "setStateOff", "()V", ())?;
        return Ok(out);
    }
    if !is_registered(device) {
        env.call::<()>(out, "setStateOutOfService", "()V", ())?;
        return Ok(out);
    }
    let phone = device.phone();
    let (numeric, name) = (operator(&phone), operator_name(&phone));
    for method in ["setVoiceRegState", "setDataRegState"] {
        // `STATE_IN_SERVICE`.
        env.call::<()>(out, method, "(I)V", (0,))?;
    }
    let types = "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V";
    let names = (env.new_string(&name)?, env.new_string(&name)?, env.new_string(&numeric)?);
    env.call::<()>(out, "setOperatorName", types, names)?;
    // `NetworkRegistrationInfo.DOMAIN_CS` and `DOMAIN_PS`, and what they are for: calls and messages, and data.
    for (domain, services) in [(1, &[1, 3][..]), (2, &[2][..])] {
        let part = cells::registration(env, session, domain, services, &numeric)?;
        let types = "(Landroid/telephony/NetworkRegistrationInfo;)V";
        env.call::<()>(out, "addNetworkRegistrationInfo", types, (part,))?;
    }
    Ok(out)
}

fn data_state(env: &Env) -> i32 {
    let is_mobile = network::now(&session(env).device, env.vm().os()) == NetworkKind::Mobile;
    if is_mobile { DATA } else { NO_DATA }
}

/// An app hears of towers only when it may know the exact place.
fn may_know_place(session: &Session) -> bool {
    session.may("android.permission.ACCESS_FINE_LOCATION") && place::is_on(&session.device)
}

fn around(env: &Env, session: &Session) -> Result<Ref, Thrown> {
    let has_tower = is_registered(&session.device) && may_know_place(session);
    java::list(env, has_tower.then_some(()), |()| cells::info(env, session))
}

/// Refuses an app that may not know the exact place, as the towers tell it. Older apps get an empty list.
fn check_place(env: &Env, session: &Session) -> Result<(), Thrown> {
    const Q: i32 = 29;
    let may = session.may("android.permission.ACCESS_FINE_LOCATION") || session.app.manifest.target_sdk < Q;
    if may || !has_modem(&session.device) {
        return Ok(());
    }
    Err(env.throw("java/lang/SecurityException", "Not allowed to access cell info"))
}

/// Somebody who hears of changes.
struct Listener {
    /// `IPhoneStateListener`.
    callback: Global,
    events: Vec<i32>,
}

/// Who listens in a runtime: to the state of the phone, and to the cards, as `IOnSubscriptionsChangedListener`.
#[derive(Default)]
struct Hub {
    states: Mutex<Vec<Arc<Listener>>>,
    cards: Mutex<Vec<Arc<Global>>>,
}

/// Tells a listener one of the things that it wants to know. Most of them never happen here.
fn tell(env: &Env, session: &Session, callback: Ref, event: i32) -> Result<(), Thrown> {
    let object = |name: &str, class: &str, value: Ref| {
        env.call::<()>(callback, name, &format!("(Landroid/telephony/{class};)V"), (value,))
    };
    let device = &session.device;
    match event {
        // `TelephonyCallback.EVENT_*`, in their order.
        1 => object("onServiceStateChanged", "ServiceState", service_state(env, session)?),
        5 if is_registered(device) && may_know_place(session) => {
            object("onCellLocationChanged", "CellIdentity", cells::identity(env, session)?)
        }
        6 => env.call(callback, "onCallStateChanged", "(I)V", (0,)),
        7 => {
            let kind = if data_state(env) == DATA { network_type(device).0 } else { 0 };
            env.call(callback, "onDataConnectionStateChanged", "(II)V", (data_state(env), kind))
        }
        9 => object("onSignalStrengthsChanged", "SignalStrength", cells::strength(env, session)?),
        11 if may_know_place(session) => {
            env.call(callback, "onCellInfoChanged", "(Ljava/util/List;)V", (around(env, session)?,))
        }
        20 => env.call(callback, "onUserMobileDataStateChanged", "(Z)V", (is_ready(device),)),
        21 => {
            let kind = if is_registered(device) { network_type(device).0 } else { 0 };
            let types = "(IIZ)V";
            let roams = network::is_roaming(device);
            let info = env.new_object("android/telephony/TelephonyDisplayInfo", types, (kind, 0, roams))?;
            object("onDisplayInfoChanged", "TelephonyDisplayInfo", info)
        }
        36 => {
            let nobody = env.new_string("")?;
            env.call(callback, "onLegacyCallStateChanged", "(ILjava/lang/String;)V", (0, nobody))
        }
        _ => Ok(()),
    }
}

/// Tells those who listen in this runtime what has changed in the card or the network.
pub(crate) fn tell_change(env: &Env, change: &Change) -> Result<(), Thrown> {
    let (session, hub) = (session(env), env.vm().extension::<Hub>());
    let is_about = |paths: &[&str]| paths.iter().any(|path| change.has(path));
    if change.has("sim") {
        for listener in hub.cards.lock().clone() {
            env.ignore(env.call::<()>(listener.get(env), "onSubscriptionsChanged", "()V", ()));
        }
    }
    let has_had_modem = slots_of(&change.before) > 0 || slots_of(&change.phone) > 0;
    if !has_had_modem || !is_about(&["sim", "network.kind", "network.is_airplane", "network.mobile"]) {
        return Ok(());
    }
    for listener in hub.states.lock().clone() {
        for event in &listener.events {
            let is_signal_only = change.paths.iter().all(|path| path == "network.mobile.signal_dbm");
            // Calls are not a part of the change, and a signal alone is not a new state.
            if matches!(event, 6 | 36) || is_signal_only && !matches!(event, 9 | 11) {
                continue;
            }
            // An app that has gone away does not listen any more.
            env.ignore(tell(env, &session, listener.callback.get(env), *event));
        }
    }
    Ok(())
}

pub(super) fn registry(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    #[allow(clippy::too_many_arguments)] // The interface has them.
    fn listen(
        s: &S,
        env: &Env,
        _hides_place: bool,
        _hides_rough_place: bool,
        _card: i32,
        _package: Ref,
        _feature: Ref,
        callback: Ref,
        events: Ref,
        at_once: bool,
    ) -> Result<(), Thrown> {
        let events = env.read_array::<i32>(events)?;
        let hub = env.vm().extension::<Hub>();
        hub.states.lock().retain(|l| l.callback.get(env) != callback);
        if events.is_empty() {
            return Ok(());
        }
        hub.states.lock().push(Arc::new(Listener { callback: env.global(callback), events: events.clone() }));
        // Without a modem there is nothing to tell, until somebody gives the phone one.
        if !at_once || !has_modem(&s.device) {
            return Ok(());
        }
        events.into_iter().try_for_each(|event| tell(env, s, callback, event))
    }
    context
        .service(context.session.clone())
        .method("listenWithEventList", listen)
        .method(
            "addOnSubscriptionsChangedListener",
            |s: &S, env: &Env, _package: Ref, _feature: Ref, listener: Ref| {
                env.vm().extension::<Hub>().cards.lock().push(Arc::new(env.global(listener)));
                if has_modem(&s.device) {
                    env.call::<()>(listener, "onSubscriptionsChanged", "()V", ())
                } else {
                    Ok(())
                }
            },
        )
        .method("removeOnSubscriptionsChangedListener", |_: &S, env: &Env, _package: Ref, listener: Ref| {
            env.vm().extension::<Hub>().cards.lock().retain(|l| l.get(env) != listener);
        })
        .build(env)
}

pub(super) fn cards_service(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    fn number_of_card(s: &S, _: &Env) -> i32 {
        if has_card(&s.device) { CARD } else { NO_CARD }
    }
    fn place_of_card(s: &S, _: &Env, card: i32) -> i32 {
        if has_card(&s.device) && card == CARD { 0 } else { NO_CARD }
    }
    let one = |s: &S, env: &Env, fits: bool| {
        check(env, s, &STATE)?;
        if fits && has_card(&s.device) { card(env, s) } else { Ok(Ref::NULL) }
    };
    let by_number = |s: &S, env: &Env| number(env, s).map(Option::unwrap_or_default);
    let mut service: Service<S> = context.service(context.session.clone());
    for name in [
        "getDefaultSubId",
        "getDefaultDataSubId",
        "getDefaultVoiceSubId",
        "getDefaultSmsSubId",
        "getActiveDataSubscriptionId",
        "getPreferredDataSubscriptionId",
    ] {
        service = service.method(name, number_of_card);
    }
    for name in ["getActiveSubscriptionInfoList", "getAvailableSubscriptionInfoList", "getAllSubInfoList"] {
        service = service.method(name, cards);
    }
    service
        .method("getPhoneId", place_of_card)
        .method("getSlotIndex", place_of_card)
        .method(
            "getSubId",
            |s: &S, _: &Env, place: i32| {
                if has_card(&s.device) && place == 0 { CARD } else { NO_CARD }
            },
        )
        .method("getActiveSubIdList", |s: &S, env: &Env| {
            env.new_array_from(if has_card(&s.device) { &[CARD][..] } else { &[] })
        })
        .method("getActiveSubInfoCount", |s: &S, env: &Env| {
            check(env, s, &STATE).map(|()| i32::from(has_card(&s.device)))
        })
        .method("getActiveSubInfoCountMax", |s: &S, _: &Env| slots_of(&s.device.phone()))
        .method("getActiveSubscriptionInfo", move |s: &S, env: &Env, card: i32| one(s, env, card == CARD))
        .method("getActiveSubscriptionInfoForSimSlotIndex", move |s: &S, env: &Env, place: i32| {
            one(s, env, place == 0)
        })
        .method("isActiveSubId", |s: &S, env: &Env, card: i32| {
            check(env, s, &STATE).map(|()| has_card(&s.device) && card == CARD)
        })
        .method("isSubscriptionEnabled", |s: &S, _: &Env, card: i32| has_card(&s.device) && card == CARD)
        .method("getPhoneNumber", by_number)
        .method("getPhoneNumberFromFirstAvailableSource", by_number)
        .build(env)
}

pub(super) fn numbers(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    let mut service: Service<S> = context.service(context.session.clone());
    for name in [
        "getDeviceId",
        "getDeviceIdForPhone",
        "getDeviceIdWithFeature",
        "getImeiForSubscriber",
        "getDeviceSvn",
        "getDeviceSvnUsingSubId",
        "getSubscriberId",
        "getSubscriberIdForSubscriber",
        "getSubscriberIdWithFeature",
        "getIccSerialNumber",
        "getIccSerialNumberForSubscriber",
        "getIccSerialNumberWithFeature",
    ] {
        service = service.method(name, move |s: &S, env: &Env| identifier(env, s, name));
    }
    for name in ["getLine1Number", "getLine1NumberForSubscriber", "getMsisdn", "getMsisdnForSubscriber"] {
        service = service.method(name, |s: &S, env: &Env| number(env, s));
    }
    for name in [
        "getLine1AlphaTag",
        "getLine1AlphaTagForSubscriber",
        "getVoiceMailNumber",
        "getVoiceMailNumberForSubscriber",
        "getVoiceMailAlphaTag",
        "getVoiceMailAlphaTagForSubscriber",
        "getGroupIdLevel1ForSubscriber",
    ] {
        service = service.method(name, |_: &S, _: &Env| Ref::NULL);
    }
    service.build(env)
}

pub(super) fn phone(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    /// `TelephonyManager.SIM_STATE_*`.
    fn state(s: &S, _: &Env, place: i32) -> i32 {
        match state_of(&s.device.phone().sim) {
            SimState::Ready if place == 0 => 5,
            SimState::PinRequired if place == 0 => 2,
            _ => 1,
        }
    }
    /// `PHONE_TYPE_GSM` or `PHONE_TYPE_NONE`.
    fn kind(s: &S, _: &Env) -> i32 {
        i32::from(has_modem(&s.device))
    }
    fn link(s: &S, env: &Env) -> Result<i32, Thrown> {
        check(env, s, &KIND)?;
        Ok(if is_registered(&s.device) { network_type(&s.device).0 } else { 0 })
    }
    fn is_ready_card(s: &S, _: &Env) -> bool {
        is_ready(&s.device)
    }
    let mut service: Service<S> = context.service(context.session.clone());
    for name in
        ["getImeiForSlot", "getPrimaryImei", "getMeidForSlot", "getDeviceId", "getDeviceIdWithFeature"]
    {
        service = service.method(name, move |s: &S, env: &Env| identifier(env, s, name));
    }
    for name in [
        "getDataNetworkType",
        "getDataNetworkTypeForSubscriber",
        "getVoiceNetworkTypeForSubscriber",
        "getNetworkTypeForSubscriber",
    ] {
        service = service.method(name, link);
    }
    for name in ["isUserDataEnabled", "isDataEnabled", "getDataEnabled"] {
        service = service.method(name, is_ready_card);
    }
    for name in
        ["isRadioOn", "isRadioOnForSubscriber", "isRadioOnWithFeature", "isRadioOnForSubscriberWithFeature"]
    {
        service =
            service.method(name, |s: &S, _: &Env| has_modem(&s.device) && !network::is_airplane(&s.device));
    }
    for name in ["getDataState", "getDataStateForSubId"] {
        service = service.method(name, |_: &S, env: &Env| data_state(env));
    }
    for name in ["getLine1NumberForDisplay", "getLine1AlphaTagForDisplay"] {
        // Nobody has changed what the card says.
        service = service.method(name, |_: &S, _: &Env| Ref::NULL);
    }
    service
        .method("getSubscriptionCarrierId", |s: &S, _: &Env| {
            carrier(&s.device.phone()).map_or(NO_CARD, |found| found.own.id)
        })
        .method("getSubscriptionSpecificCarrierId", |s: &S, _: &Env| {
            carrier(&s.device.phone()).map_or(NO_CARD, |found| found.specific.id)
        })
        .method("getSubscriptionCarrierName", |s: &S, env: &Env| {
            java::text(env, carrier(&s.device.phone()).map(|found| found.own.name))
        })
        .method("getSubscriptionSpecificCarrierName", |s: &S, env: &Env| {
            java::text(env, carrier(&s.device.phone()).map(|found| found.specific.name))
        })
        .method("getCarrierIdFromMccMnc", |_: &S, _: &Env, _place: i32, operator: Option<String>| {
            operator.and_then(|operator| carriers::of_network(&operator)).unwrap_or(NO_CARD)
        })
        .method("getCarrierIdListVersion", |s: &S, env: &Env| {
            check(env, s, &["READ_PRIVILEGED_PHONE_STATE"]).map(|()| 0)
        })
        .method("getNetworkCountryIsoForPhone", |s: &S, _: &Env| {
            let country = s.device.phone().sim.country.clone();
            country.filter(|_| is_registered(&s.device)).unwrap_or_default()
        })
        .method("getSimStateForSlotIndex", state)
        .method("getActivePhoneType", kind)
        .method("getActivePhoneTypeForSlot", kind)
        // `CALL_STATE_IDLE` and `DATA_ACTIVITY_NONE`.
        .method("getCallState", |_: &S, _: &Env| 0)
        .method("getCallStateForSubscription", |_: &S, _: &Env| 0)
        .method("getDataActivity", |_: &S, _: &Env| 0)
        .method("getDataActivityForSubId", |_: &S, _: &Env| 0)
        .method("getAllCellInfo", |s: &S, env: &Env| {
            check_place(env, s)?;
            around(env, s)
        })
        .method("requestCellInfoUpdate", |s: &S, env: &Env, _card: i32, callback: Ref| {
            check_place(env, s)?;
            env.call::<()>(callback, "onCellInfo", "(Ljava/util/List;)V", (around(env, s)?,))
        })
        .method("getCellLocation", |s: &S, env: &Env| {
            if is_registered(&s.device) && may_know_place(s) {
                cells::identity(env, s)
            } else {
                Ok(Ref::NULL)
            }
        })
        .method("getServiceStateForSubscriber", |s: &S, env: &Env| {
            if !has_modem(&s.device) {
                return Ok(Ref::NULL);
            }
            check(env, s, &STATE)?;
            service_state(env, s)
        })
        .method("getSignalStrength", |s: &S, env: &Env| {
            if is_registered(&s.device) { cells::strength(env, s) } else { Ok(Ref::NULL) }
        })
        .method("hasIccCard", |s: &S, _: &Env| has_card(&s.device))
        .method("hasIccCardUsingSlotIndex", |s: &S, _: &Env, place: i32| has_card(&s.device) && place == 0)
        // The first digits of an IMEI are those of the model, and no secret.
        .method("getTypeAllocationCodeForSlot", |s: &S, _: &Env, place: i32| {
            let phone = s.device.phone();
            let imei = phone.sim.imei.as_ref().and_then(|all| all.get(place.max(0) as usize))?;
            imei.get(..8).map(str::to_owned)
        })
        .method("isModemEnabledForSlot", |s: &S, _: &Env, place: i32| {
            (0..slots_of(&s.device.phone())).contains(&place)
        })
        // `MULTISIM_ALLOWED` and `MULTISIM_NOT_SUPPORTED_BY_HARDWARE`.
        .method("isMultiSimSupported", |s: &S, _: &Env| i32::from(slots_of(&s.device.phone()) < 2))
        // The numbers that work without a card.
        .method("isEmergencyNumber", |_: &S, _: &Env, number: String| {
            matches!(number.as_str(), "112" | "911")
        })
        .build(env)
}

/// Tells all apps that there is another card.
pub(crate) fn announce(env: &Env, change: &Change) -> Result<(), Thrown> {
    use super::activity::broadcasts;
    if !broadcasts::exist(env.vm()) {
        return Ok(());
    }
    let (before, now) = (state_of(&change.before.sim), state_of(&change.phone.sim));
    if before == SimState::Absent && now == before {
        return Ok(());
    }
    let state = match now {
        SimState::Ready => "LOADED",
        SimState::Absent => "ABSENT",
        SimState::PinRequired => "LOCKED",
    };
    broadcasts::broadcasts(env).send_system(env, "android.intent.action.SIM_STATE_CHANGED", |intent| {
        let types = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
        for (name, value) in [("ss", state), ("phoneName", "Phone")] {
            env.call::<Ref>(intent, "putExtra", types, (env.new_string(name)?, env.new_string(value)?))?;
        }
        Ok(())
    })?;
    let now = carrier(&change.phone);
    if carrier(&change.before) == now {
        return Ok(());
    }
    const CHANGED: &str = "android.telephony.action.SUBSCRIPTION_CARRIER_IDENTITY_CHANGED";
    broadcasts::broadcasts(env).send_system(env, CHANGED, |intent| {
        broadcasts::put_int(env, intent, "android.telephony.extra.SUBSCRIPTION_ID", CARD)?;
        let id = now.map_or(NO_CARD, |found| found.own.id);
        broadcasts::put_int(env, intent, "android.telephony.extra.CARRIER_ID", id)?;
        let types = "(Ljava/lang/String;Ljava/lang/CharSequence;)Landroid/content/Intent;";
        let key = env.new_string("android.telephony.extra.CARRIER_NAME")?;
        let name = java::text(env, now.map(|found| found.own.name))?;
        env.call::<Ref>(intent, "putExtra", types, (key, name)).map(drop)
    })
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn phone(json: Value) -> Phone {
        Phone::read(&json).unwrap()
    }

    fn property(phone: &Phone, name: &str) -> Option<String> {
        properties(phone).into_iter().find(|(own, _)| *own == name).map(|(_, value)| value)
    }

    #[test]
    fn a_phone_without_a_description_has_no_modem() {
        assert_eq!((slots_of(&Phone::default()), properties(&Phone::default())), (0, vec![]));
    }

    #[test]
    fn a_card_is_there_when_somebody_names_its_operator() {
        let sim = json!({ "operator": "00101", "operator_name": "Example", "country": "de" });
        let one = phone(json!({ "sim": sim }));
        assert_eq!((slots_of(&one), state_of(&one.sim)), (1, SimState::Ready));
        assert_eq!(property(&one, "gsm.sim.operator.numeric").as_deref(), Some("00101"));
        assert_eq!(property(&one, "gsm.operator.alpha").as_deref(), Some("Example"));
        let flies = phone(json!({ "sim": sim, "network": { "is_airplane": true } }));
        assert_eq!(property(&flies, "gsm.operator.numeric").as_deref(), Some(""));
        assert_eq!(property(&flies, "gsm.sim.operator.numeric").as_deref(), Some("00101"));
        let two = phone(json!({ "sim": { "slots": 2, "operator": "00101" } }));
        assert_eq!(property(&two, "gsm.sim.state").as_deref(), Some("LOADED,ABSENT"));
        assert_eq!(property(&two, "persist.radio.multisim.config").as_deref(), Some("dsds"));
    }

    #[test]
    fn the_tower_of_another_operator_has_its_own_number() {
        let abroad = phone(json!({
            "sim": { "operator": "00101", "operator_name": "Example" },
            "network": { "kind": "mobile", "mobile": { "is_roaming": true, "cell": { "mcc": "999", "mnc": "70" } } }
        }));
        assert_eq!((operator(&abroad), operator_name(&abroad)), ("99970".to_owned(), String::new()));
        assert_eq!(property(&abroad, "gsm.operator.isroaming").as_deref(), Some("true"));
    }
}
