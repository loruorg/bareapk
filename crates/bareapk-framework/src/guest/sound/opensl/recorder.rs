//! The interface of recorders.

use super::engine::{MANAGEMENT, OBJECT};
use super::player::{CONFIGURATION, QUEUE, SIMPLE_QUEUE, mode, position, set_mode};
use super::transport::EVENTS;
use super::{Class, Interface, result};

pub(super) static RECORDERS: Class =
    Class { always: &[&OBJECT, &MANAGEMENT, &RECORD], asked: &[&QUEUE, &SIMPLE_QUEUE, &CONFIGURATION] };

static RECORD: Interface = Interface {
    id: "RECORD",
    methods: &[
        ("SetRecordState", Some(set_mode)),
        ("GetRecordState", Some(mode)),
        (
            "SetDurationLimit",
            Some(|c| {
                let Some(s) = c.sound() else { return result::PARAMETER_INVALID };
                s.set_limit(c.argument(0) as u32);
                result::SUCCESS
            }),
        ),
        ("GetPosition", Some(position)),
        EVENTS[0],
        EVENTS[1],
        EVENTS[2],
        EVENTS[3],
        EVENTS[4],
        EVENTS[5],
        EVENTS[6],
        EVENTS[7],
    ],
};
