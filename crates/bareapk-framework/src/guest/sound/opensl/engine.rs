//! Engines and output mixes, and the interface that every object has.

use bareapk_native::user;

use super::player::{FILES, QUEUES};
use super::recorder::RECORDERS;
use super::sound::Sound;
use super::{Call, Class, Interface, What, create, result};

pub(super) static ENGINES: Class =
    Class { always: &[&OBJECT, &MANAGEMENT, &ENGINE, &CAPABILITIES], asked: &[] };
pub(super) static MIXES: Class = Class { always: &[&OBJECT, &MANAGEMENT, &MIX], asked: &[] };

const UNREALIZED: u32 = 1;
const REALIZED: u32 = 2;
/// News of an object: something that was asked for has ended.
const ASYNC_TERMINATION: u64 = 2;
/// The loudspeaker that the system chooses.
const DEFAULT_OUTPUT: u32 = 0xffff_fffe;

pub(super) static OBJECT: Interface = Interface {
    id: "OBJECT",
    methods: &[
        ("Realize", Some(realize)),
        // Nothing takes an object away from the app, so there is nothing to resume.
        ("Resume", Some(|_| result::PRECONDITIONS_VIOLATED)),
        (
            "GetState",
            Some(|c| {
                let realized = c.object.life.lock().realized;
                c.give(0, if realized { REALIZED } else { UNREALIZED })
            }),
        ),
        ("GetInterface", Some(interface)),
        (
            "RegisterCallback",
            Some(|c| {
                c.object.life.lock().callback = Some((c.argument(0), c.argument(1))).filter(|f| f.0 != 0);
                result::SUCCESS
            }),
        ),
        ("AbortAsyncOperation", Some(|_| result::SUCCESS)),
        ("Destroy", Some(destroy)),
        // All objects can play at once.
        ("SetPriority", Some(|_| result::SUCCESS)),
        ("GetPriority", Some(|c| c.give(0, 0i32).max(c.give(1, 0u32)))),
        ("SetLossOfControlInterfaces", Some(|_| result::SUCCESS)),
    ],
};

/// Interfaces are chosen when an object is made.
pub(super) static MANAGEMENT: Interface = Interface {
    id: "DYNAMICINTERFACEMANAGEMENT",
    methods: &[
        ("AddInterface", None),
        ("RemoveInterface", None),
        ("ResumeInterface", None),
        ("RegisterCallback", Some(|_| result::SUCCESS)),
    ],
};

static ENGINE: Interface = Interface {
    id: "ENGINE",
    methods: &[
        ("CreateLEDDevice", None),
        ("CreateVibraDevice", None),
        ("CreateAudioPlayer", Some(create_player)),
        ("CreateAudioRecorder", Some(create_recorder)),
        ("CreateMidiPlayer", None),
        ("CreateListener", None),
        ("Create3DGroup", None),
        (
            "CreateOutputMix",
            Some(|c| {
                let asked = (c.argument(1) as u32, c.argument(2), c.argument(3));
                create(c.guest, c.t, c.argument(0), &MIXES, What::Mix, asked)
            }),
        ),
        ("CreateMetadataExtractor", None),
        ("CreateExtensionObject", None),
        ("QueryNumSupportedInterfaces", None),
        ("QuerySupportedInterfaces", None),
        ("QueryNumSupportedExtensions", Some(|c| c.give(0, 0u32))),
        ("QuerySupportedExtension", Some(|_| result::PARAMETER_INVALID)),
        ("IsExtensionSupported", Some(|c| c.give(1, 0u32))),
    ],
};

static CAPABILITIES: Interface = Interface {
    id: "ENGINECAPABILITIES",
    methods: &[
        // The profile of phones.
        ("QuerySupportedProfiles", Some(|c| c.give(0, 1u16))),
        ("QueryAvailableVoices", None),
        ("QueryNumberOfMIDISynthesizers", Some(|c| c.give(0, 0u16))),
        // Version 1.0.1.
        ("QueryAPIVersion", Some(|c| c.give(0, 1u16).max(c.give(1, 0u16)).max(c.give(2, 1u16)))),
        ("QueryLEDCapabilities", None),
        ("QueryVibraCapabilities", None),
        ("IsThreadSafe", Some(|c| c.give(0, 1u32))),
    ],
};

static MIX: Interface = Interface {
    id: "OUTPUTMIX",
    methods: &[
        (
            "GetDestinationOutputDeviceIDs",
            Some(|c| {
                let room = user::read::<i32>(c.argument(0)).unwrap_or(0);
                if c.argument(1) != 0 && room < 1 {
                    return result::BUFFER_INSUFFICIENT;
                }
                if c.argument(1) != 0 {
                    c.give(1, DEFAULT_OUTPUT).max(c.give(0, 1i32))
                } else {
                    c.give(0, 1i32)
                }
            }),
        ),
        ("RegisterDeviceChangeCallback", Some(|_| result::SUCCESS)),
        ("ReRoute", None),
    ],
};

fn realize(c: &mut Call) -> u32 {
    if c.object.life.lock().realized {
        return result::PRECONDITIONS_VIOLATED;
    }
    let done = match c.sound() {
        Some(s) => s.realize(c),
        None => result::SUCCESS,
    };
    let mut life = c.object.life.lock();
    life.realized = done == result::SUCCESS;
    let (realized, callback) = (life.realized, life.callback);
    drop(life);
    if c.argument(0) as u32 == 0 {
        return done;
    }
    // The object is ready, but the app waits for the call.
    if let Some((function, word)) = callback {
        let state = if realized { REALIZED } else { UNREALIZED };
        let arguments = [c.interface(), word, ASYNC_TERMINATION, done.into(), state.into(), 0];
        c.guest.worker(c.t, "OpenSL", move |t| {
            // The thread ends in any case.
            let _ = t.call(function, &arguments);
        });
    }
    result::SUCCESS
}

fn interface(c: &mut Call) -> u32 {
    let Ok(wanted) = user::read::<super::Id>(c.argument(0)) else { return result::PARAMETER_INVALID };
    let found = c.object.interfaces.iter().find(|i| super::id(i.id) == wanted);
    // The configuration is for the time before.
    let ready = c.object.life.lock().realized || found.is_some_and(|i| i.id == "ANDROIDCONFIGURATION");
    let name = found.filter(|_| ready).and_then(|i| c.object.name(i.id));
    let given = c.give(1, name.unwrap_or(0));
    match (ready, name) {
        (false, _) => result::PRECONDITIONS_VIOLATED,
        (true, None) => result::FEATURE_UNSUPPORTED,
        (true, Some(_)) => given,
    }
}

fn destroy(c: &mut Call) -> u32 {
    if let Some(s) = c.sound() {
        s.end();
    }
    let mut all = c.guest.opensl.objects.lock();
    for word in &c.object.words {
        all.remove(&(&raw const *word as u64));
    }
    result::SUCCESS
}

fn create_player(c: &mut Call) -> u32 {
    let asked = (c.argument(3) as u32, c.argument(4), c.argument(5));
    match Sound::player(c, c.argument(1), c.argument(2)) {
        Ok(sound) => {
            let class = if sound.is_file() { &FILES } else { &QUEUES };
            create(c.guest, c.t, c.argument(0), class, What::Sound(Box::new(sound)), asked)
        }
        Err(e) => e,
    }
}

fn create_recorder(c: &mut Call) -> u32 {
    let asked = (c.argument(3) as u32, c.argument(4), c.argument(5));
    match Sound::recorder(c, c.argument(1), c.argument(2)) {
        Ok(sound) => create(c.guest, c.t, c.argument(0), &RECORDERS, What::Sound(Box::new(sound)), asked),
        Err(e) => e,
    }
}
