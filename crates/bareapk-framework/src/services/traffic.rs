//! `INetworkStatsService`: how much the app has sent and received, in all of its sessions.
//!
//! The profile keeps one entry for each hour with traffic, and one more for the traffic over a mobile network. This device has one
//! app, so it is also the traffic of the device.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use bareapk_control::Phone;
use bareapk_control::phone::{Change, NetworkKind};
use bareapk_os::Traffic;
use bareapk_vm::{Env, Invocation, Ref, Thrown, Value, Vm};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use super::Context;
use super::telephony::has_modem;
use crate::callback::far_callback;
use crate::kept;
use crate::phone::network;
use crate::session::{Session, app_user, session};

const FILE: &str = "traffic.json";
const HOUR_MS: i64 = 3_600_000;
/// As long as a phone keeps the traffic of single apps.
const KEPT_HOURS: usize = 90 * 24;

/// `NetworkTemplate.MATCH_MOBILE`, and `MATCH_CARRIER` for the mobile network of a card.
const MATCH_MOBILE: [i32; 2] = [1, 10];
/// `TrafficStats.UNSUPPORTED` and `NetworkStats.UID_ALL`.
const UNSUPPORTED: i64 = -1;
const EVERYBODY: i32 = -1;
const LOOPBACK: &str = "lo";

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Hour {
    /// Milliseconds since 1970.
    start: i64,
    received: u64,
    received_packets: u64,
    sent: u64,
    sent_packets: u64,
    #[serde(default)]
    is_mobile: bool,
}

impl Hour {
    fn add(&mut self, more: Traffic) {
        self.received += more.received;
        self.received_packets += more.received_packets;
        self.sent += more.sent;
        self.sent_packets += more.sent_packets;
    }
}

#[derive(Default)]
struct State {
    hours: Vec<Hour>,
    /// What is already in `hours`, and the part of it that went over a mobile network in this session.
    seen: Traffic,
    mobile: Traffic,
    is_on_mobile: bool,
}

pub(crate) struct History {
    file: PathBuf,
    state: Mutex<State>,
}

#[derive(Default)]
struct Slot(OnceLock<Arc<History>>);

fn history(session: &Session) -> Arc<History> {
    let file = || session.options.profile.join(FILE);
    let is_on_mobile = is_on_mobile(&session.device.phone());
    let make = |file, hours| Arc::new(History::new(file, hours, is_on_mobile));
    kept::slot(&session.state::<Slot>().0, file, make).clone()
}

fn is_on_mobile(phone: &Phone) -> bool {
    network::kind(phone) == NetworkKind::Mobile
}

/// The phone has another connection. What went over the one before counts for that one. All processes have one history.
pub(crate) fn network_changed(env: &Env, change: &Change) {
    let (before, now) = (is_on_mobile(&change.before), is_on_mobile(&change.phone));
    if before != now {
        let os = env.vm().os();
        history(&session(env)).change(os.traffic(), before, now, os.wall_millis());
    }
}

/// Writes the traffic of this session to the profile, for its end.
pub(crate) fn save(vm: &Vm, session: &Session) {
    let total = vm.os().traffic();
    if total == Traffic::default() {
        return;
    }
    if let Some(history) = session.state::<Slot>().0.get() {
        return history.update(total, vm.os().wall_millis());
    }
    // Nobody has read the file yet, and the end of a session does not wait for the disk.
    let (file, now) = (session.options.profile.join(FILE), vm.os().wall_millis());
    let is_on_mobile = is_on_mobile(&session.device.phone());
    bareapk_os::work_behind(move || {
        let hours = kept::read(&file);
        History::new(file, hours, is_on_mobile).update(total, now);
    });
}

fn add(hours: &mut Vec<Hour>, now: i64, is_mobile: bool, more: Traffic) {
    let start = now - now.rem_euclid(HOUR_MS);
    // An hour has two entries at most.
    let same = hours.iter_mut().rev().take(2).find(|h| h.start == start && h.is_mobile == is_mobile);
    match same {
        Some(hour) => hour.add(more),
        None => {
            let mut hour = Hour { start, is_mobile, ..Hour::default() };
            hour.add(more);
            hours.push(hour);
        }
    }
    let old = hours.len().saturating_sub(KEPT_HOURS);
    hours.drain(..old);
}

impl History {
    /// A damaged file loses numbers that only a statistic shows.
    fn new(file: PathBuf, hours: Vec<Hour>, is_on_mobile: bool) -> History {
        History { file, state: Mutex::new(State { hours, is_on_mobile, ..State::default() }) }
    }

    /// Notes what the session has sent and received until now.
    fn update(&self, total: Traffic, now: i64) {
        self.note(&mut self.state.lock(), total, now);
    }

    fn change(&self, total: Traffic, before: bool, after: bool, now: i64) {
        let mut state = self.state.lock();
        state.is_on_mobile = before;
        self.note(&mut state, total, now);
        state.is_on_mobile = after;
    }

    fn note(&self, state: &mut State, total: Traffic, now: i64) {
        let more = Traffic {
            received: total.received - state.seen.received,
            received_packets: total.received_packets - state.seen.received_packets,
            sent: total.sent - state.seen.sent,
            sent_packets: total.sent_packets - state.seen.sent_packets,
        };
        if more == Traffic::default() {
            return;
        }
        add(&mut state.hours, now, state.is_on_mobile, more);
        state.seen = total;
        if state.is_on_mobile {
            state.mobile.received += more.received;
            state.mobile.received_packets += more.received_packets;
            state.mobile.sent += more.sent;
            state.mobile.sent_packets += more.sent_packets;
        }
        kept::write(&self.file, &state.hours);
    }

    /// The hours that begin in a span of time, over the one kind of network, or over both.
    fn between(&self, vm: &Vm, from: i64, to: i64, is_mobile: Option<bool>) -> Vec<Hour> {
        self.update(vm.os().traffic(), vm.os().wall_millis());
        let state = self.state.lock();
        let fits = |h: &&Hour| {
            h.start + HOUR_MS > from && h.start < to && is_mobile.is_none_or(|wanted| h.is_mobile == wanted)
        };
        state.hours.iter().filter(fits).copied().collect()
    }

    /// What went over the one kind of network in this session.
    fn over(&self, vm: &Vm, is_mobile: bool) -> Traffic {
        let all = vm.os().traffic();
        self.update(all, vm.os().wall_millis());
        let mobile = self.state.lock().mobile;
        if is_mobile {
            return mobile;
        }
        Traffic {
            received: all.received - mobile.received,
            received_packets: all.received_packets - mobile.received_packets,
            sent: all.sent - mobile.sent,
            sent_packets: all.sent_packets - mobile.sent_packets,
        }
    }
}

/// `NetworkStats.Entry` for the whole device or one app.
fn entry(env: &Env, uid: i32, hours: &[Hour]) -> Result<Ref, Thrown> {
    let sum = |field: fn(&Hour) -> u64| hours.iter().map(field).sum::<u64>() as i64;
    let numbers =
        (sum(|h| h.received), sum(|h| h.received_packets), sum(|h| h.sent), sum(|h| h.sent_packets));
    // No interface, any set of processes, no tag, and no counted operations.
    let arguments = (Ref::NULL, uid, 0, 0, numbers.0, numbers.1, numbers.2, numbers.3, 0i64);
    env.new_object("android/net/NetworkStats$Entry", "(Ljava/lang/String;IIIJJJJJ)V", arguments)
}

fn summary(env: &Env, uid: i32, hours: &[Hour]) -> Result<Ref, Thrown> {
    let now: i64 = env.call_static("android/os/SystemClock", "elapsedRealtime", "()J", ())?;
    let out = env.new_object("android/net/NetworkStats", "(JI)V", (now, 1))?;
    if !hours.is_empty() {
        let text = "(Landroid/net/NetworkStats$Entry;)Landroid/net/NetworkStats;";
        env.call::<Ref>(out, "insertEntry", text, (entry(env, uid, hours)?,))?;
    }
    Ok(out)
}

fn by_hour(env: &Env, fields: i32, uid: i32, hours: &[Hour]) -> Result<Ref, Thrown> {
    let class = "android/net/NetworkStatsHistory";
    let out = env.new_object(class, "(JII)V", (HOUR_MS, hours.len() as i32, fields))?;
    for hour in hours {
        let entry = entry(env, uid, &[*hour])?;
        let text = "(JJLandroid/net/NetworkStats$Entry;)V";
        env.call::<()>(out, "recordData", text, (hour.start, hour.start + HOUR_MS, entry))?;
    }
    Ok(out)
}

/// The arguments of a method by their types, because its variants differ only in some of them.
struct Asked {
    /// `NetworkTemplate`.
    template: Ref,
    ints: Vec<i32>,
    longs: Vec<i64>,
}

fn asked(call: &Invocation<'_>) -> Asked {
    let mut out = Asked { template: Ref::NULL, ints: Vec::new(), longs: Vec::new() };
    for value in (0..call.len()).filter_map(|n| call.arg(n)) {
        match value {
            Value::Ref(r) => out.template = r,
            Value::Int(n) => out.ints.push(n),
            Value::Long(n) => out.longs.push(n),
            _ => {}
        }
    }
    out
}

/// `INetworkStatsSession`.
fn open(env: &Env, history: &Arc<History>) -> Result<Ref, Thrown> {
    let history = history.clone();
    far_callback(env, "android/net/INetworkStatsSession", move |env, call| {
        let own = app_user(env) as i32;
        let name = call.method().name();
        match name.as_ref() {
            "close" => return Ok(Value::Void),
            "asBinder" => return Ok(Value::Ref(Ref::NULL)),
            "getRelevantUids" => return env.new_array_from(&[own]).map(Value::Ref),
            _ => {}
        }
        let asked = asked(call);
        let (from, to) = match asked.longs[..] {
            [from, to] => (from, to),
            _ => (i64::MIN, i64::MAX),
        };
        let rule = env.call::<i32>(asked.template, "getMatchRule", "()I", ())?;
        let hours = history.between(env.vm(), from.max(0), to, Some(MATCH_MOBILE.contains(&rule)));
        let made = match (name.as_ref(), &asked.ints[..]) {
            ("getDeviceSummaryForNetwork" | "getSummaryForNetwork", _) => summary(env, EVERYBODY, &hours),
            ("getSummaryForAllUid", _) => summary(env, own, &hours),
            // Nobody puts tags on sockets here.
            ("getTaggedSummaryForAllUid", _) => summary(env, own, &[]),
            ("getHistoryForNetwork" | "getHistoryIntervalForNetwork", [fields]) => {
                by_hour(env, *fields, EVERYBODY, &hours)
            }
            ("getHistoryForUid" | "getHistoryIntervalForUid", [uid, _set, tag, fields]) => {
                let known = *uid == own && *tag == 0;
                by_hour(env, *fields, *uid, if known { &hours } else { &[] })
            }
            _ => {
                env.vm().note_missing(&call.method().full_name());
                Ok(Ref::NULL)
            }
        };
        made.map(Value::Ref)
    })
}

/// A number of `TrafficStats`: received bytes, received packets, sent bytes, sent packets, then the same for TCP packets.
fn number(all: Traffic, kind: i32) -> i64 {
    let value = match kind {
        0 => all.received,
        1 | 4 => all.received_packets,
        2 => all.sent,
        3 | 5 => all.sent_packets,
        _ => return UNSUPPORTED,
    };
    value as i64
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    type H = Arc<History>;
    let own = |env: &Env| app_user(env) as i32;
    context
        .service(history(context.session))
        .method("openSession", |h: &H, env: &Env| open(env, h))
        .method("openSessionForUsageStats", |h: &H, env: &Env, _flags: i32, _package: String| open(env, h))
        .method("getTotalStats", |_: &H, env: &Env, kind: i32| number(env.vm().os().traffic(), kind))
        .method("getUidStats", move |_: &H, env: &Env, uid: i32, kind: i32| {
            if uid == own(env) { number(env.vm().os().traffic(), kind) } else { UNSUPPORTED }
        })
        .method("getIfaceStats", |h: &H, env: &Env, name: String, kind: i32| {
            let has_cable = network::kind(&session(env).device.phone()) == NetworkKind::Ethernet;
            let other = if has_cable { NetworkKind::Ethernet } else { NetworkKind::Wifi };
            if name == LOOPBACK {
                0
            } else if name == network::interface(NetworkKind::Mobile) {
                number(h.over(env.vm(), true), kind)
            } else if name == network::interface(other) {
                number(h.over(env.vm(), false), kind)
            } else {
                UNSUPPORTED
            }
        })
        .method("getMobileIfaces", |_: &H, env: &Env| {
            let has_modem = has_modem(&session(env).device);
            let mobile = [network::interface(NetworkKind::Mobile)];
            env.new_string_array(if has_modem { &mobile[..] } else { &[] })
        })
        .method("getDataLayerSnapshotForUid", move |h: &H, env: &Env, uid: i32| {
            summary(
                env,
                uid,
                &if uid == own(env) { h.between(env.vm(), 0, i64::MAX, None) } else { Vec::new() },
            )
        })
        .method("incrementOperationCount", |_: &H, _: &Env, _uid: i32, _tag: i32, _count: i32| {})
        .method("forceUpdate", |h: &H, env: &Env| {
            h.update(env.vm().os().traffic(), env.vm().os().wall_millis())
        })
        .build(env)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_hours() {
        let some = Traffic { received: 5, received_packets: 1, sent: 2, sent_packets: 1 };
        let mut hours = Vec::new();
        add(&mut hours, 10 * HOUR_MS + 5, false, some);
        add(&mut hours, 11 * HOUR_MS - 1, false, some);
        add(&mut hours, 11 * HOUR_MS, false, some);
        let starts: Vec<_> = hours.iter().map(|h| (h.start / HOUR_MS, h.received, h.sent_packets)).collect();
        assert_eq!(starts, [(10, 10, 2), (11, 5, 1)]);
        (0..KEPT_HOURS as i64).for_each(|n| add(&mut hours, (20 + n) * HOUR_MS, false, some));
        assert_eq!((hours.len(), hours[0].start), (KEPT_HOURS, 20 * HOUR_MS));
    }

    #[test]
    fn each_kind_of_network_has_its_traffic() {
        let file = std::env::temp_dir().join(format!("bareapk-test-traffic-{}.json", std::process::id()));
        let history = History::new(file.clone(), Vec::new(), false);
        let all = |bytes| Traffic { received: bytes, received_packets: 1, sent: 0, sent_packets: 0 };
        history.update(all(5), HOUR_MS);
        history.change(all(7), false, true, HOUR_MS);
        history.change(all(10), true, false, HOUR_MS);
        history.update(all(14), HOUR_MS);
        let state = history.state.lock();
        let of = |is_mobile| -> u64 {
            state.hours.iter().filter(|h| h.is_mobile == is_mobile).map(|h| h.received).sum()
        };
        assert_eq!((of(false), of(true), state.mobile.received), (11, 3, 3));
        bareapk_os::wait_for_saves(std::time::Duration::from_secs(10));
        let _ = std::fs::remove_file(file);
    }
}
