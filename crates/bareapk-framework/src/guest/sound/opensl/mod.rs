//! `libOpenSLES`: objects with interfaces. An interface is a pointer to a pointer to a table of functions.
//!
//! The tables are made with the first engine. What the app holds for an interface is the address of a word in its object, so
//! the same functions serve every object.

mod engine;
mod player;
mod recorder;
mod sound;
mod transport;

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use bareapk_native::{Abi, Loan, Thread, user};
use parking_lot::Mutex;

use super::{Answer, Guest, Library, addresses};
use sound::Sound;

const LIBRARY: &str = "libOpenSLES.so";

/// `SL_RESULT_*`.
mod result {
    pub const SUCCESS: u32 = 0;
    pub const PRECONDITIONS_VIOLATED: u32 = 1;
    pub const PARAMETER_INVALID: u32 = 2;
    pub const MEMORY_FAILURE: u32 = 3;
    pub const BUFFER_INSUFFICIENT: u32 = 7;
    pub const CONTENT_CORRUPTED: u32 = 8;
    pub const CONTENT_UNSUPPORTED: u32 = 9;
    pub const CONTENT_NOT_FOUND: u32 = 10;
    pub const FEATURE_UNSUPPORTED: u32 = 12;
    pub const INTERNAL_ERROR: u32 = 13;
}

/// What a function of an interface gets.
struct Call<'a> {
    guest: &'a Guest,
    object: Arc<Object>,
    t: &'a mut Thread,
}

impl Call<'_> {
    /// An argument after the interface itself.
    fn argument(&self, i: usize) -> u64 {
        self.t.argument(i + 1)
    }

    /// What the app holds for the interface.
    fn interface(&self) -> u64 {
        self.t.argument(0)
    }

    /// Writes an address to the place in an argument.
    fn give_address(&self, i: usize, v: u64) -> u32 {
        let written = self.t.write_address(self.argument(i), v);
        if written.is_ok() { result::SUCCESS } else { result::PARAMETER_INVALID }
    }

    /// Writes a result to the address in an argument.
    fn give<T: user::Plain>(&self, i: usize, v: T) -> u32 {
        if user::write(self.argument(i), v).is_ok() { result::SUCCESS } else { result::PARAMETER_INVALID }
    }

    fn missing(&self, what: &str) {
        self.t.process().note_missing(format!("{LIBRARY}: {what}"));
    }

    /// The player or the recorder that the interface belongs to. Nothing else has an interface that asks for it.
    fn sound(&self) -> Option<&Sound> {
        match &self.object.what {
            What::Sound(s) => Some(s),
            What::Engine | What::Mix => None,
        }
    }
}

type Method = fn(&mut Call) -> u32;

/// An interface: its name after `SL_IID_`, and its functions in the order of the table. Those without code are reported.
struct Interface {
    id: &'static str,
    methods: &'static [(&'static str, Option<Method>)],
}

/// Two names for one interface.
const QUEUES: [&str; 2] = ["BUFFERQUEUE", "ANDROIDSIMPLEBUFFERQUEUE"];

impl Interface {
    /// Whether an app means this interface.
    fn is(&self, wanted: &Id) -> bool {
        let is_queue = QUEUES.contains(&self.id) && QUEUES.iter().any(|name| id(name) == *wanted);
        is_queue || id(self.id) == *wanted
    }
}

/// A kind of object, with the interfaces that it always has and those that it has when the app asks for them.
struct Class {
    always: &'static [&'static Interface],
    asked: &'static [&'static Interface],
}

enum What {
    Engine,
    Mix,
    Sound(Box<Sound>),
}

struct Life {
    realized: bool,
    /// Function and word for news about the object.
    callback: Option<(u64, u64)>,
}

struct Object {
    interfaces: Vec<&'static Interface>,
    /// The address of a table for each interface. The app holds the places of these words.
    words: Loan,
    abi: Abi,
    life: Mutex<Life>,
    what: What,
}

impl Object {
    /// What the app holds for each interface.
    fn names(&self) -> impl Iterator<Item = u64> {
        let place = move |i| self.abi.address(self.words.address() + i * self.abi.word());
        (0..self.interfaces.len() as u64).map(place)
    }

    /// What the app holds for an interface.
    fn name(&self, id: &str) -> Option<u64> {
        let at = self.interfaces.iter().position(|i| i.id == id)?;
        self.names().nth(at)
    }
}

/// The library compares only this much of what the variable of an interface points at.
type Id = [u8; 16];

/// Content for the variable of an interface. The start of the name is enough to tell them apart.
fn id(name: &str) -> Id {
    let mut out = [0; 16];
    for (to, from) in out.iter_mut().zip(name.bytes()) {
        *to = from;
    }
    out
}

struct Table {
    interface: &'static Interface,
    /// The addresses of the functions.
    methods: Loan,
}

/// Everything that the library has made for the app.
#[derive(Default)]
pub(in crate::guest) struct State {
    /// `None` when there is no memory for them.
    tables: OnceLock<Option<Vec<Table>>>,
    /// Objects by what the app holds for each of their interfaces.
    objects: Mutex<HashMap<u64, Arc<Object>>>,
}

impl State {
    /// Ends all players and recorders, and forgets every object.
    pub fn close(&self) {
        // An object stands there once for each of its interfaces.
        for object in std::mem::take(&mut *self.objects.lock()).into_values() {
            if let What::Sound(sound) = &object.what {
                sound.close();
            }
        }
    }
}

/// Every interface that has code.
fn interfaces() -> Vec<&'static Interface> {
    let classes = [&engine::ENGINES, &engine::MIXES, &player::QUEUES, &player::FILES, &recorder::RECORDERS];
    let mut all: Vec<&Interface> =
        classes.iter().flat_map(|c| c.always.iter().chain(c.asked)).copied().collect();
    all.sort_by_key(|i| i.id);
    all.dedup_by_key(|i| i.id);
    all
}

impl Table {
    fn new(g: &Guest, t: &Thread, interface: &'static Interface) -> Option<Table> {
        let add = |(name, method): &(&'static str, Option<Method>)| {
            let (guest, name, method) = (g.me.clone(), *name, *method);
            let run = move |t: &mut Thread| {
                let name_of_self = t.argument(0);
                let found = guest.upgrade().and_then(|g| {
                    let object = g.opensl.objects.lock().get(&name_of_self).cloned();
                    Some((object?, g))
                });
                let result = match (found, method) {
                    (None, _) => result::PARAMETER_INVALID,
                    (Some((object, guest)), Some(method)) => method(&mut Call { guest: &guest, object, t }),
                    (Some(_), None) => {
                        t.process().note_missing(format!("{LIBRARY}: {}.{name}", interface.id));
                        result::FEATURE_UNSUPPORTED
                    }
                };
                t.give(result.into());
                Ok(())
            };
            // Without room for more functions, a call ends the app where it happens.
            t.process().add_function(Box::new(run)).unwrap_or(0)
        };
        let methods: Vec<u64> = interface.methods.iter().map(add).collect();
        Some(Table { interface, methods: t.lend(t.abi().words(&methods)).ok()? })
    }
}

/// Makes an object and gives the app its first interface.
fn create(g: &Guest, t: &Thread, out: u64, class: &Class, what: What, asked: (u32, u64, u64)) -> u32 {
    let make = || interfaces().into_iter().map(|i| Table::new(g, t, i)).collect();
    let Some(tables) = g.opensl.tables.get_or_init(make) else { return result::MEMORY_FAILURE };
    let mut own = class.always.to_vec();
    let (count, ids, required) = asked;
    for i in 0..u64::from(count) {
        let Some(wanted) = read_id(t, ids + t.abi().word() * i) else { return result::PARAMETER_INVALID };
        if own.iter().any(|i| i.is(&wanted)) {
            continue;
        }
        match class.asked.iter().find(|a| a.is(&wanted)) {
            Some(found) => own.push(found),
            // An app can live without what it does not require.
            None if user::read::<u32>(required + 4 * i).unwrap_or(0) == 0 => (),
            None => {
                let name = String::from_utf8_lossy(&wanted).trim_end_matches('\0').to_owned();
                t.process().note_missing(format!("{LIBRARY}: interface {name}"));
                return result::FEATURE_UNSUPPORTED;
            }
        }
    }
    let table =
        |i: &&Interface| tables.iter().find(|t| t.interface.id == i.id).map_or(0, |t| t.methods.address());
    let words: Vec<u64> = own.iter().map(table).collect();
    let Ok(words) = t.lend(t.abi().words(&words)) else { return result::MEMORY_FAILURE };
    let life = Mutex::new(Life { realized: false, callback: None });
    let object = Arc::new(Object { interfaces: own, words, abi: t.abi(), life, what });
    if t.write_address(out, object.names().next().unwrap_or(0)).is_err() {
        return result::PARAMETER_INVALID;
    }
    g.opensl.objects.lock().extend(object.names().map(|name| (name, object.clone())));
    result::SUCCESS
}

/// The content behind the `SLInterfaceID` at an address.
fn read_id(t: &Thread, at: u64) -> Option<Id> {
    t.read_address(at).ok().and_then(|id| user::read(id).ok())
}

fn create_engine(g: &Guest, t: &mut Thread) -> Answer {
    // The options only say whether calls from several threads are safe, and they always are.
    let asked = (t.argument(3) as u32, t.argument(4), t.argument(5));
    Ok(create(g, t, t.argument(0), &engine::ENGINES, What::Engine, asked).into())
}

/// Interfaces of an engine, for apps that ask first.
fn count_engine_interfaces(_: &Guest, t: &mut Thread) -> Answer {
    let count = (engine::ENGINES.always.len() + engine::ENGINES.asked.len()) as u32;
    Ok(user::write(t.argument(0), count).map_or(result::PARAMETER_INVALID, |()| result::SUCCESS).into())
}

/// The names of all interfaces that the headers have.
const IDS: [&str; 53] = [
    "NULL",
    "OBJECT",
    "AUDIOIODEVICECAPABILITIES",
    "LED",
    "VIBRA",
    "METADATAEXTRACTION",
    "METADATATRAVERSAL",
    "DYNAMICSOURCE",
    "OUTPUTMIX",
    "PLAY",
    "PREFETCHSTATUS",
    "PLAYBACKRATE",
    "SEEK",
    "RECORD",
    "EQUALIZER",
    "VOLUME",
    "DEVICEVOLUME",
    "BUFFERQUEUE",
    "PRESETREVERB",
    "ENVIRONMENTALREVERB",
    "EFFECTSEND",
    "3DGROUPING",
    "3DCOMMIT",
    "3DLOCATION",
    "3DDOPPLER",
    "3DSOURCE",
    "3DMACROSCOPIC",
    "MUTESOLO",
    "DYNAMICINTERFACEMANAGEMENT",
    "MIDIMESSAGE",
    "MIDIMUTESOLO",
    "MIDITEMPO",
    "MIDITIME",
    "AUDIODECODERCAPABILITIES",
    "AUDIOENCODER",
    "AUDIOENCODERCAPABILITIES",
    "BASSBOOST",
    "PITCH",
    "RATEPITCH",
    "VIRTUALIZER",
    "VISUALIZATION",
    "ENGINE",
    "ENGINECAPABILITIES",
    "THREADSYNC",
    "ANDROIDEFFECT",
    "ANDROIDEFFECTSEND",
    "ANDROIDEFFECTCAPABILITIES",
    "ANDROIDCONFIGURATION",
    "ANDROIDSIMPLEBUFFERQUEUE",
    "ANDROIDBUFFERQUEUESOURCE",
    "ANDROIDACOUSTICECHOCANCELLATION",
    "ANDROIDAUTOMATICGAINCONTROL",
    "ANDROIDNOISESUPPRESSION",
];

pub(in crate::guest) fn register(library: Library) -> Library {
    let library = library.functions(&[
        ("slCreateEngine", create_engine),
        ("slQueryNumSupportedEngineInterfaces", count_engine_interfaces),
    ]);
    IDS.iter().fold(library, |library, name| library.pointer(&format!("SL_IID_{name}"), &id(name)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_interface_has_its_own_id() {
        let mut all: Vec<Id> = IDS.iter().map(|i| id(i)).collect();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), IDS.len());
        assert!(interfaces().iter().all(|i| IDS.contains(&i.id)));
    }
}
