//! Sprinting and swimming of the own player.
//!
//! Java swims whoever sprints under water and has no word of its own for it: the server decides,
//! and its pose gives the client the small box. Bedrock tells when it starts and stops to swim,
//! also without a sprint; the sprint the Java server gets follows that while the player is in
//! water, and only there.

use soulshale_protocol::packets::play::serverbound::PlayerAction;

use super::Session;
use crate::packets::{self as bp, input};

/// What swimming made of the client's sprint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Swim {
    /// Nothing: Java sprints when the client does.
    #[default]
    Free,
    /// The client swims without a sprint of its own: the Java sprint ends with the swim.
    Sprint,
    /// The client sprints but stopped swimming in the water: Java sprints again outside it.
    Halted,
}

impl Session {
    /// What the input changes about the Java sprint.
    pub(super) fn sprint_input(&mut self, i: &bp::AuthInput) -> Option<PlayerAction> {
        let (starts, stops) = (i.has(input::START_SWIMMING), i.has(input::STOP_SWIMMING));
        // A start and a stop in one tick cancel each other out.
        let (starts, stops) = (starts && !stops, stops && !starts);
        let halted = self.world.as_ref()?.swim == Swim::Halted;
        let wet = (starts || stops || halted) && self.in_water();
        let w = self.world.as_mut()?;
        let resume = std::mem::take(&mut w.sprint_stopped) && w.sprinting && !halted;
        // Sneaking on foot ends a sprint on Bedrock, also on its own server.
        let swimming = w.me.flags & crate::entity::shared::SWIMMING != 0;
        let sneaks = i.has(input::START_SNEAKING) && w.sprinting && !w.flying && !swimming;
        let ends = i.has(input::STOP_SPRINTING) || sneaks;
        if starts && wet && !w.flying {
            let sprints = w.sprinting && !ends;
            let own = sprints && w.swim != Swim::Sprint || i.has(input::START_SPRINTING);
            w.swim = if own { Swim::Free } else { Swim::Sprint };
            w.sprinting = true;
            return (!sprints || halted || resume).then_some(PlayerAction::StartSprinting);
        }
        if ends || stops && w.swim == Swim::Sprint {
            w.swim = Swim::Free;
            w.sprinting = false;
            return Some(PlayerAction::StopSprinting);
        }
        if i.has(input::START_SPRINTING) || resume || halted && !wet {
            w.swim = Swim::Free;
            w.sprinting = true;
            return Some(PlayerAction::StartSprinting);
        }
        if stops && wet && w.sprinting && !halted {
            w.swim = Swim::Halted;
            return Some(PlayerAction::StopSprinting);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::footing::tests::{input as input_at, view};
    use soulshale_protocol::SharedPacket;
    use soulshale_protocol::packets::play::clientbound::SetEntityData;
    use soulshale_protocol::types::RawBytes;

    #[test]
    fn swimming_is_a_sprint_in_water_and_the_server_sets_the_box() {
        use PlayerAction::{StartSprinting as Start, StopSprinting as Stop};
        let mut s = crate::session::skins::tests::session();
        let water = "minecraft:water";
        s.blocks = view(&[
            ([5, 299, 5], "minecraft:stone"),
            ([9, 300, 9], water),
            ([9, 301, 9], water),
        ]);
        let step = |s: &mut Session, wet: bool, flags: &[u32]| {
            let at = if wet { 9.5 } else { 5.5 };
            s.world.as_mut().unwrap().pos = [at, 300.0, at];
            let flags = flags.iter().fold(0, |f, b| f | 1 << b);
            s.sprint_input(&input_at([at, 300.0, at], flags, 0.0))
        };
        let (start, stop) = (input::START_SWIMMING, input::STOP_SWIMMING);
        // On land the flag does nothing.
        assert_eq!(step(&mut s, false, &[start]), None);
        assert_eq!(step(&mut s, true, &[start, stop]), None);
        // A swim without a sprint ends with it.
        assert_eq!(step(&mut s, true, &[start]), Some(Start));
        assert_eq!(s.own_size(), (0.6, 1.8), "until the server says so");
        assert_eq!(step(&mut s, true, &[]), None);
        assert_eq!(step(&mut s, false, &[stop]), Some(Stop));
        // A sprint into the water, a stop there, and out of it.
        assert_eq!(step(&mut s, false, &[input::START_SPRINTING]), Some(Start));
        assert_eq!(step(&mut s, true, &[start]), None);
        assert_eq!(step(&mut s, true, &[stop]), Some(Stop));
        s.world.as_mut().unwrap().sprint_stopped = true;
        assert_eq!(step(&mut s, true, &[]), None);
        assert_eq!(step(&mut s, false, &[]), Some(Start));
        assert_eq!(step(&mut s, false, &[input::STOP_SPRINTING]), Some(Stop));

        // The pose (index 6, serializer 20) of the server.
        s.java_packet(
            SharedPacket::of(&SetEntityData {
                entity_id: 1,
                items: RawBytes(vec![6, 20, crate::entity::POSE_SWIMMING, 0xff]),
            })
            .body(),
        );
        assert_eq!(s.own_size(), (0.6, 0.6));
    }
}
