//! The tower that the phone uses, and its signal, as the objects of Android.

use bareapk_control::phone::{Cell, MobileType};
use bareapk_os::abi::CLOCK_BOOTTIME;
use bareapk_vm::{Env, Ref, Thrown};

use super::{may_know_place, network, network_type, operator, operator_name};
use crate::session::Session;

/// `CellInfo.UNAVAILABLE`.
const UNKNOWN: i32 = i32::MAX;

/// The classes of each kind of network.
fn names(kind: MobileType) -> &'static str {
    match kind {
        MobileType::G2 => "Gsm",
        MobileType::G3 => "Wcdma",
        MobileType::Lte => "Lte",
        MobileType::G5 => "Nr",
    }
}

fn kind(session: &Session) -> MobileType {
    network::mobile(&session.device).kind.unwrap_or(MobileType::Lte)
}

fn number(value: Option<u64>) -> i32 {
    value.and_then(|value| i32::try_from(value).ok()).unwrap_or(UNKNOWN)
}

/// The band of a channel. The older kinds of network do not tell it.
fn bands(env: &Env, kind: MobileType, channel: i32) -> Result<Ref, Thrown> {
    let method = match kind {
        MobileType::Lte => "getOperatingBandForEarfcn",
        MobileType::G5 => "getOperatingBandForNrarfcn",
        MobileType::G2 | MobileType::G3 => return env.new_array::<i32>(0),
    };
    if channel == UNKNOWN {
        return env.new_array::<i32>(0);
    }
    // It is below zero for a channel that no band has.
    let band: i32 = env.call_static("android/telephony/AccessNetworkUtils", method, "(I)I", (channel,))?;
    env.new_array_from(if band > 0 { std::slice::from_ref(&band) } else { &[] })
}

/// `CellIdentity` of the tower.
pub(super) fn identity(env: &Env, session: &Session) -> Result<Ref, Thrown> {
    let phone = session.device.phone();
    let Cell { area, id, physical_id, channel, .. } = phone.network.mobile.cell.clone();
    let (area, physical, channel) = (number(area), number(physical_id), number(channel));
    let numeric = operator(&phone);
    let (mcc, mnc) = numeric.split_at_checked(3).unwrap_or_default();
    let (mcc, mnc) = (env.new_string(mcc)?, env.new_string(mnc)?);
    let name = env.new_string(&operator_name(&phone))?;
    let others = env.new_object("java/util/ArrayList", "()V", ())?;
    let kind = kind(session);
    let bands = bands(env, kind, channel)?;
    let class = format!("android/telephony/CellIdentity{}", names(kind));
    const TEXT: &str = "Ljava/lang/String;";
    const LIST: &str = "Ljava/util/Collection;";
    const GROUP: &str = "Landroid/telephony/ClosedSubscriberGroupInfo;";
    match kind {
        // Area, number, channel, code of the base station.
        MobileType::G2 => {
            let types = format!("(IIII{TEXT}{TEXT}{TEXT}{TEXT}{LIST})V");
            let arguments = (area, number(id), channel, physical, mcc, mnc, name, name, others);
            env.new_object(&class, &types, arguments)
        }
        MobileType::G3 => {
            let types = format!("(IIII{TEXT}{TEXT}{TEXT}{TEXT}{LIST}{GROUP})V");
            let arguments = (area, number(id), physical, channel, mcc, mnc, name, name, others, Ref::NULL);
            env.new_object(&class, &types, arguments)
        }
        // The last number is the width of the band, which nobody has said.
        MobileType::Lte => {
            let types = format!("(IIII[II{TEXT}{TEXT}{TEXT}{TEXT}{LIST}{GROUP})V");
            let arguments = (
                number(id),
                physical,
                area,
                channel,
                bands,
                UNKNOWN,
                mcc,
                mnc,
                name,
                name,
                others,
                Ref::NULL,
            );
            env.new_object(&class, &types, arguments)
        }
        MobileType::G5 => {
            let types = format!("(III[I{TEXT}{TEXT}J{TEXT}{TEXT}{LIST})V");
            let cell = id.map_or(i64::MAX, |id| id as i64);
            let arguments = (physical, area, channel, bands, mcc, mnc, cell, name, name, others);
            env.new_object(&class, &types, arguments)
        }
    }
}

/// `CellSignalStrength` of one kind. The kinds that the phone does not use know nothing.
fn strength_of(env: &Env, kind: MobileType, signal: Option<i32>) -> Result<Ref, Thrown> {
    let class = format!("android/telephony/CellSignalStrength{}", names(kind));
    let Some(signal) = signal else { return env.new_object(&class, "()V", ()) };
    let out = match kind {
        // The power, errors and the distance.
        MobileType::G2 => env.new_object(&class, "(III)V", (signal.clamp(-113, -51), UNKNOWN, UNKNOWN)),
        // The power of all, errors, the power of the tower, and its part.
        MobileType::G3 => {
            let all = signal.clamp(-113, -51);
            env.new_object(&class, "(IIII)V", (all, UNKNOWN, signal.clamp(-120, -24), UNKNOWN))
        }
        // The power of all, that of the tower, its quality, and how far it is above the noise.
        MobileType::Lte => {
            let arguments = ((signal + 30).clamp(-113, -51), signal, -10, 12, UNKNOWN, UNKNOWN);
            env.new_object(&class, "(IIIIII)V", arguments)
        }
        MobileType::G5 => {
            let arguments = (UNKNOWN, UNKNOWN, UNKNOWN, signal, -10, 12);
            env.new_object(&class, "(IIIIII)V", arguments)
        }
    }?;
    // The bars of a phone come from the limits of its operator, and those of the classes are others.
    const LIMITS: &str = "Landroid/os/PersistableBundle;";
    let manager = "android/telephony/CarrierConfigManager";
    let limits: Ref = env.call_static(manager, "getDefaultConfig", &format!("(){LIMITS}"), ())?;
    let types = format!("({LIMITS}Landroid/telephony/ServiceState;)V");
    env.call::<()>(out, "updateLevel", &types, (limits, Ref::NULL))?;
    Ok(out)
}

/// `SignalStrength`, which has a part for each kind of network.
pub(super) fn strength(env: &Env, session: &Session) -> Result<Ref, Thrown> {
    let signal = network::mobile(&session.device).signal_dbm;
    let own = kind(session);
    let is_on = super::is_registered(&session.device);
    let part = |kind| strength_of(env, kind, signal.filter(|_| is_on && kind == own));
    let nobody =
        |name: &str| env.new_object(&format!("android/telephony/CellSignalStrength{name}"), "()V", ());
    let parts = (
        nobody("Cdma")?,
        part(MobileType::G2)?,
        part(MobileType::G3)?,
        nobody("Tdscdma")?,
        part(MobileType::Lte)?,
        part(MobileType::G5)?,
    );
    const ONE: &str = "Landroid/telephony/CellSignalStrength";
    let types = format!("({ONE}Cdma;{ONE}Gsm;{ONE}Wcdma;{ONE}Tdscdma;{ONE}Lte;{ONE}Nr;)V");
    env.new_object("android/telephony/SignalStrength", &types, parts)
}

/// `CellInfo` of the tower.
pub(super) fn info(env: &Env, session: &Session) -> Result<Ref, Thrown> {
    let kind = kind(session);
    let name = names(kind);
    let (identity, signal) = (identity(env, session)?, network::mobile(&session.device).signal_dbm);
    let strength = strength_of(env, kind, signal)?;
    let now = env.vm().os().clock_gettime(CLOCK_BOOTTIME).unwrap_or_default();
    let (class, one) = (format!("android/telephony/CellInfo{name}"), "Landroid/telephony/Cell");
    // `CONNECTION_PRIMARY_SERVING`, and that the phone has signed in there.
    if kind == MobileType::Lte {
        let types = format!("(IZJ{one}IdentityLte;{one}SignalStrengthLte;{one}ConfigLte;)V");
        let config = env.new_object("android/telephony/CellConfigLte", "()V", ())?;
        return env.new_object(&class, &types, (1, true, now, identity, strength, config));
    }
    let types = format!("(IZJ{one}Identity{name};{one}SignalStrength{name};)V");
    env.new_object(&class, &types, (1, true, now, identity, strength))
}

/// `NetworkRegistrationInfo`: the phone has signed in to a network for calls or for data.
pub(super) fn registration(
    env: &Env,
    session: &Session,
    domain: i32,
    services: &[i32],
    numeric: &str,
) -> Result<Ref, Thrown> {
    const CLASS: &str = "android/telephony/NetworkRegistrationInfo$Builder";
    let out = env.new_object(CLASS, "()V", ())?;
    let set =
        |name: &str, value: i32| env.call::<Ref>(out, name, &format!("(I)L{CLASS};"), (value,)).map(drop);
    set("setDomain", domain)?;
    // `TRANSPORT_TYPE_WWAN`, and at home or as a guest.
    set("setTransportType", 1)?;
    set("setRegistrationState", if network::is_roaming(&session.device) { 5 } else { 1 })?;
    set("setAccessNetworkTechnology", network_type(&session.device).0)?;
    let services = crate::java::list(env, services.iter(), |service| {
        env.call_static("java/lang/Integer", "valueOf", "(I)Ljava/lang/Integer;", (*service,))
    })?;
    env.call::<Ref>(out, "setAvailableServices", &format!("(Ljava/util/List;)L{CLASS};"), (services,))?;
    let numeric = env.new_string(numeric)?;
    env.call::<Ref>(out, "setRegisteredPlmn", &format!("(Ljava/lang/String;)L{CLASS};"), (numeric,))?;
    if may_know_place(session) {
        let types = format!("(Landroid/telephony/CellIdentity;)L{CLASS};");
        env.call::<Ref>(out, "setCellIdentity", &types, (identity(env, session)?,))?;
    }
    env.call(out, "build", "()Landroid/telephony/NetworkRegistrationInfo;", ())
}
