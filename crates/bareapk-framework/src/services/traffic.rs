//! `INetworkStatsService`: how much the app has sent and received, in all of its sessions.
//!
//! The profile keeps one entry for each hour with traffic. This device has one app, so it is also the traffic of the device.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use bareapk_os::Traffic;
use bareapk_vm::{Env, Invocation, Ref, Thrown, Value, Vm};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use super::Context;
use crate::callback::far_callback;
use crate::kept;
use crate::session::Session;

const FILE: &str = "traffic.json";
const HOUR_MS: i64 = 3_600_000;
/// As long as a phone keeps the traffic of single apps.
const KEPT_HOURS: usize = 90 * 24;

/// `NetworkTemplate.MATCH_MOBILE`, which fits to nothing here, because the device has only Wi-Fi.
const MATCH_MOBILE: i32 = 1;
/// `TrafficStats.UNSUPPORTED` and `NetworkStats.UID_ALL`.
const UNSUPPORTED: i64 = -1;
const EVERYBODY: i32 = -1;
const WIFI: &str = "wlan0";
const LOOPBACK: &str = "lo";

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Hour {
    /// Milliseconds since 1970.
    start: i64,
    received: u64,
    received_packets: u64,
    sent: u64,
    sent_packets: u64,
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
    /// What is already in `hours`.
    seen: Traffic,
}

pub(crate) struct History {
    file: PathBuf,
    state: Mutex<State>,
}

#[derive(Default)]
struct Slot(OnceLock<Arc<History>>);

fn history(vm: &Vm, session: &Session) -> Arc<History> {
    let file = || session.options.profile.join(FILE);
    kept::slot(&vm.extension::<Slot>().0, file, |file, hours| Arc::new(History::new(file, hours))).clone()
}

/// Writes the traffic of this session to the profile, for its end.
pub(crate) fn save(vm: &Vm, session: &Session) {
    let total = vm.os().traffic();
    if total == Traffic::default() {
        return;
    }
    if let Some(history) = vm.extension::<Slot>().0.get() {
        return history.update(total);
    }
    // Nobody has read the file yet, and the end of a session does not wait for the disk.
    let file = session.options.profile.join(FILE);
    bareapk_os::work_behind(move || {
        let hours = kept::read(&file);
        History::new(file, hours).update(total);
    });
}

fn add(hours: &mut Vec<Hour>, now: i64, more: Traffic) {
    let start = now - now.rem_euclid(HOUR_MS);
    match hours.last_mut() {
        Some(last) if last.start == start => last.add(more),
        _ => {
            let mut hour = Hour { start, ..Hour::default() };
            hour.add(more);
            hours.push(hour);
        }
    }
    let old = hours.len().saturating_sub(KEPT_HOURS);
    hours.drain(..old);
}

impl History {
    /// A damaged file loses numbers that only a statistic shows.
    fn new(file: PathBuf, hours: Vec<Hour>) -> History {
        History { file, state: Mutex::new(State { hours, seen: Traffic::default() }) }
    }

    /// Notes what the session has sent and received until now.
    fn update(&self, total: Traffic) {
        let mut state = self.state.lock();
        let more = Traffic {
            received: total.received - state.seen.received,
            received_packets: total.received_packets - state.seen.received_packets,
            sent: total.sent - state.seen.sent,
            sent_packets: total.sent_packets - state.seen.sent_packets,
        };
        if more == Traffic::default() {
            return;
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_millis() as i64);
        add(&mut state.hours, now, more);
        state.seen = total;
        kept::write(&self.file, &state.hours);
    }

    /// The hours that begin in a span of time.
    fn between(&self, vm: &Vm, from: i64, to: i64) -> Vec<Hour> {
        self.update(vm.os().traffic());
        let state = self.state.lock();
        state.hours.iter().filter(|h| h.start + HOUR_MS > from && h.start < to).copied().collect()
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
        let own = env.vm().os().getuid() as i32;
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
        let is_mobile = env.call::<i32>(asked.template, "getMatchRule", "()I", ())? == MATCH_MOBILE;
        let hours = if is_mobile { Vec::new() } else { history.between(env.vm(), from.max(0), to) };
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
fn number(vm: &Vm, kind: i32) -> i64 {
    let all = vm.os().traffic();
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
    let own = |env: &Env| env.vm().os().getuid() as i32;
    context
        .service(history(env.vm(), context.session))
        .method("openSession", |h: &H, env: &Env| open(env, h))
        .method("openSessionForUsageStats", |h: &H, env: &Env, _flags: i32, _package: String| open(env, h))
        .method("getTotalStats", |_: &H, env: &Env, kind: i32| number(env.vm(), kind))
        .method(
            "getUidStats",
            move |_: &H, env: &Env, uid: i32, kind: i32| {
                if uid == own(env) { number(env.vm(), kind) } else { UNSUPPORTED }
            },
        )
        .method("getIfaceStats", |_: &H, env: &Env, name: String, kind: i32| match name.as_str() {
            WIFI => number(env.vm(), kind),
            LOOPBACK => 0,
            _ => UNSUPPORTED,
        })
        .method("getMobileIfaces", |_: &H, env: &Env| env.new_string_array::<&str>(&[]))
        .method("getDataLayerSnapshotForUid", move |h: &H, env: &Env, uid: i32| {
            summary(env, uid, &if uid == own(env) { h.between(env.vm(), 0, i64::MAX) } else { Vec::new() })
        })
        .method("incrementOperationCount", |_: &H, _: &Env, _uid: i32, _tag: i32, _count: i32| {})
        .method("forceUpdate", |h: &H, env: &Env| h.update(env.vm().os().traffic()))
        .build(env)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_hours() {
        let some = Traffic { received: 5, received_packets: 1, sent: 2, sent_packets: 1 };
        let mut hours = Vec::new();
        add(&mut hours, 10 * HOUR_MS + 5, some);
        add(&mut hours, 11 * HOUR_MS - 1, some);
        add(&mut hours, 11 * HOUR_MS, some);
        let starts: Vec<_> = hours.iter().map(|h| (h.start / HOUR_MS, h.received, h.sent_packets)).collect();
        assert_eq!(starts, [(10, 10, 2), (11, 5, 1)]);
        (0..KEPT_HOURS as i64).for_each(|n| add(&mut hours, (20 + n) * HOUR_MS, some));
        assert_eq!((hours.len(), hours[0].start), (KEPT_HOURS, 20 * HOUR_MS));
    }
}
