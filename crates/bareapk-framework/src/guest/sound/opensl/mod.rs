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

use bareapk_native::{Thread, user};
use parking_lot::Mutex;

use super::{Answer, Guest, Library};
use sound::Sound;

const LIBRARY: &str = "libOpenSLES.so";

/// `SL_RESULT_*`.
mod result {
    pub const SUCCESS: u32 = 0;
    pub const PRECONDITIONS_VIOLATED: u32 = 1;
    pub const PARAMETER_INVALID: u32 = 2;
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
    /// The address of a table for each interface.
    words: Box<[u64]>,
    life: Mutex<Life>,
    what: What,
}

impl Object {
    /// What the app holds for an interface.
    fn name(&self, id: &str) -> Option<u64> {
        let at = self.interfaces.iter().position(|i| i.id == id)?;
        Some(&raw const self.words[at] as u64)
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
    methods: Box<[u64]>,
}

/// Everything that the library has made for the app.
#[derive(Default)]
pub(in crate::guest) struct State {
    tables: OnceLock<Vec<Table>>,
    /// Objects by what the app holds for each of their interfaces.
    objects: Mutex<HashMap<u64, Arc<Object>>>,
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
    fn new(g: &Guest, t: &Thread, interface: &'static Interface) -> Table {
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
        Table { interface, methods: interface.methods.iter().map(add).collect() }
    }
}

/// Makes an object and gives the app its first interface.
fn create(g: &Guest, t: &Thread, out: u64, class: &Class, what: What, asked: (u32, u64, u64)) -> u32 {
    let tables =
        g.opensl.tables.get_or_init(|| interfaces().into_iter().map(|i| Table::new(g, t, i)).collect());
    let mut own = class.always.to_vec();
    let (count, ids, required) = asked;
    for i in 0..u64::from(count) {
        let Some(wanted) = read_id(ids + 8 * i) else { return result::PARAMETER_INVALID };
        match class.asked.iter().find(|a| id(a.id) == wanted) {
            Some(found) => own.push(found),
            None if class.always.iter().any(|a| id(a.id) == wanted) => (),
            // An app can live without what it does not require.
            None if user::read::<u32>(required + 4 * i).unwrap_or(0) == 0 => (),
            None => {
                let name = String::from_utf8_lossy(&wanted).trim_end_matches('\0').to_owned();
                t.process().note_missing(format!("{LIBRARY}: interface {name}"));
                return result::FEATURE_UNSUPPORTED;
            }
        }
    }
    let table = |i: &&Interface| {
        tables.iter().find(|t| t.interface.id == i.id).map_or(0, |t| t.methods.as_ptr() as u64)
    };
    let words = own.iter().map(table).collect();
    let life = Mutex::new(Life { realized: false, callback: None });
    let object = Arc::new(Object { interfaces: own, words, life, what });
    let first = object.words.as_ptr() as u64;
    if user::write(out, first).is_err() {
        return result::PARAMETER_INVALID;
    }
    let mut all = g.opensl.objects.lock();
    for word in &object.words {
        all.insert(&raw const *word as u64, object.clone());
    }
    result::SUCCESS
}

/// The content behind the `SLInterfaceID` at an address.
fn read_id(at: u64) -> Option<Id> {
    user::read::<u64>(at).ok().and_then(|id| user::read(id).ok())
}

fn create_engine(g: &Guest, t: &mut Thread) -> Answer {
    if !t.abi().is_wide() {
        // The tables lie where 32-bit code cannot see them.
        t.process().note_missing(format!("{LIBRARY} for 32-bit code"));
        return Ok(result::FEATURE_UNSUPPORTED.into());
    }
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
