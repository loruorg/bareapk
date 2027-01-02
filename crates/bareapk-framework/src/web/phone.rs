//! The facts of the phone for pages.

use std::sync::Arc;

use bareapk_control::phone::{BatteryStatus, MobileType, NetworkKind};
use bareapk_vm::Vm;
use bareapk_web::page::{Graphics, Network, Phone};

use crate::phone::{battery, card, network};
use crate::session::Session;

/// As they are now. `platform` and `memory` are those of the kernel.
pub(super) fn facts(vm: &Arc<Vm>, session: &Session, platform: &str, memory: u64) -> Phone {
    let battery = battery::seen(&session.device);
    // A phone that does not name its card leaves pages that of the computer.
    let graphics = card(vm, session).and_then(|card| {
        Some(Graphics {
            vendor: card.vendor?,
            renderer: card.renderer?,
            extensions: card.extensions.unwrap_or_default(),
            limits: card.limits.into_iter().collect(),
        })
    });
    Phone {
        platform: platform.to_owned(),
        memory,
        battery_percent: battery.percent.unwrap_or(100),
        is_charging: battery.status != Some(BatteryStatus::Discharging),
        network: match network::now(&session.device, &session.os) {
            NetworkKind::Ethernet => Network::Ethernet,
            NetworkKind::Mobile => Network::Mobile {
                generation: match network::mobile(&session.device).kind {
                    Some(MobileType::G2) => 2,
                    Some(MobileType::G3) => 3,
                    Some(MobileType::G5) => 5,
                    Some(MobileType::Lte) | None => 4,
                },
            },
            // Without a connection, the browser itself says so.
            NetworkKind::Wifi | NetworkKind::None => Network::Wifi,
        },
        clock_offset: session.os.clock_offset(),
        processors: session.device.phone().processor.cores.as_ref().map(|cores| cores.len() as u32),
        graphics,
    }
}
