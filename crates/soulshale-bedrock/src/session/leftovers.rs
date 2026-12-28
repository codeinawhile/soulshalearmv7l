//! What goes when a chunk is unloaded, the world changes or the server makes a new player: the
//! Java client drops its chunks, level and player object, the frontend what it keeps of them.

use soulshale_protocol::packets::play::serverbound as psb;

use super::{Entity, Kind, Session, rid};
use crate::entity;
use crate::packets::{self as bp, id, meta};

/// Whether the block at `pos` is in the chunk.
pub(super) fn inside(pos: [i32; 3], chunk: (i32, i32)) -> bool {
    (pos[0] >> 4, pos[2] >> 4) == chunk
}

impl Session {
    /// `forget_level_chunk`.
    pub(super) fn java_forget_chunk(&mut self, pos: i64) {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::as_conversions,
            reason = "`ChunkPos.asLong` packs x and z in 32 bits each"
        )]
        let chunk = (pos as i32, pos.wrapping_shr(32) as i32);
        self.blocks.forget(chunk.0, chunk.1);
        self.chunk_blocks_gone(chunk, &[]);
        self.stop_records(|jukebox| inside(jukebox, chunk));
        self.forget_cracks(chunk);
    }

    /// The blocks of a chunk are gone (`heads`: the player heads of those that replace them).
    pub(super) fn chunk_blocks_gone(&mut self, chunk: (i32, i32), heads: &[[i32; 3]]) {
        if let Some(w) = &mut self.world {
            w.lecterns.retain(|&p| !inside(p, chunk));
        }
        self.predictions.forget_actors(chunk);
        let gone: Vec<_> = self
            .heads
            .keys()
            .copied()
            .filter(|p| inside(*p, chunk) && !heads.contains(p))
            .collect();
        for pos in gone {
            self.head_gone(pos);
        }
    }

    /// Stops the songs of the jukeboxes `at`: the server no longer tells when they end.
    fn stop_records(&mut self, at: impl Fn([i32; 3]) -> bool) {
        let gone: Vec<_> = self.records.extract_if(|p, _| at(*p)).collect();
        for (_, name) in gone {
            // Bedrock stops every sound of that name.
            if !self.records.values().any(|n| *n == name) {
                self.send(id::STOP_SOUND, &bp::stop_sound(&name, false));
            }
        }
    }

    /// Another world: what belonged to the blocks and entities of the old one.
    pub(super) fn world_gone(&mut self) {
        self.stop_records(|_| true);
        self.dancers.clear();
        self.gestures.clear();
        self.event_flags.clear();
        self.spawning = None;
        self.used = None;
        self.taking_book = false;
        self.editing_sign = None;
        if let Some(w) = &mut self.world {
            w.frames = super::frames::Frames::default();
            w.early_chunks.clear();
            w.ride_jump = super::vehicle::RideJump::default();
        }
    }

    /// The server made a new player (`respawn` without the old entity data, a server switch):
    /// it starts with the defaults, which Java does not send.
    pub(super) fn new_player(&mut self) {
        let Some(w) = &mut self.world else {
            return;
        };
        let died = w.dead || w.me.pose == entity::POSE_DYING;
        w.me = Entity {
            kind: Kind::Player,
            ..Entity::default()
        };
        w.air = entity::FULL_AIR;
        w.blocking = None;
        w.input = psb::Input::default();
        w.swim = super::sprint::Swim::default();
        // Who still sprints tells the server again.
        w.sprinting &= !died;
        w.sprint_stopped = w.sprinting;
        let m = bp::Metadata::default()
            .long(meta::FLAGS_TWO, 0)
            .block_pos(meta::BED_POSITION, [0; 3])
            .byte(meta::PLAYER_FLAGS, 0)
            .float(meta::FREEZING_EFFECT_STRENGTH, 0.0);
        let runtime = rid(w.entity_id);
        self.send(id::SET_ACTOR_DATA, &bp::set_actor_data(runtime, &m));
        self.own_attribute("minecraft:absorption", 0.0, 0.0);
        self.combat_new_player();
    }
}

#[cfg(test)]
mod tests {
    use super::super::skins::tests::{load, session, texture_value};
    use super::*;
    use soulshale_protocol::SharedPacket;
    use soulshale_protocol::packets::play::clientbound::{GameMode, SetEntityData};
    use soulshale_protocol::types::RawBytes;

    /// The ids of the packets sent since the last call.
    fn sent(s: &mut Session) -> Vec<u32> {
        let held = std::mem::take(&mut s.held);
        held.into_iter().map(|(p, _)| p).collect()
    }

    fn chunk(x: i32, z: i32) -> i64 {
        i64::from(x) & 0xffff_ffff | i64::from(z) << 32
    }

    #[test]
    fn a_chunk_takes_its_heads_lecterns_and_songs_along() {
        let mut s = session();
        let value = texture_value("ab");
        load(&s, &crate::skin::texture_of(&value).unwrap(), "skin.head");
        let head = soulshale_data::block::BlockId::by_name("minecraft:player_head").unwrap();
        let head = u32::from(head.default_state().0);
        // More heads than a player is shown at once, on a way through negative chunks too.
        for x in -100..100 {
            s.head_found([x * 16 + 3, 70, -5], head, &value);
            let shown = sent(&mut s);
            assert!(shown.contains(&id::ADD_PLAYER), "head {x}");
            let record = [x * 16 + 4, 70, -5];
            s.records.insert(record, "record.cat".into());
            s.world.as_mut().unwrap().lecterns.insert(record);
            s.java_forget_chunk(chunk(x, 0));
            assert!(sent(&mut s).is_empty(), "another chunk");
            s.java_forget_chunk(chunk(x, -1));
            assert_eq!(sent(&mut s), [id::REMOVE_ACTOR, id::STOP_SOUND]);
        }
        assert!(s.heads.is_empty() && s.records.is_empty());
        assert!(s.world.as_ref().unwrap().lecterns.is_empty());
    }

    #[test]
    fn another_world_and_a_new_player_start_clean() {
        let mut s = session();
        let data = |s: &mut Session, items: &[u8]| {
            s.java_packet(
                SharedPacket::of(&SetEntityData {
                    entity_id: 1,
                    items: RawBytes([items, &[0xff]].concat()),
                })
                .body(),
            );
            sent(s)
        };
        // Only the absorption (index 17, a float) changes.
        let hearts = [&[17, 3][..], &4.0f32.to_be_bytes()].concat();
        sent(&mut s);
        assert_eq!(data(&mut s, &hearts), [id::UPDATE_ATTRIBUTES]);

        // On fire (index 0), then dead; a rocket, a frame and a song were there.
        data(&mut s, &[0, 0, 1]);
        s.rocket_attached(9, Some(1));
        s.records.insert([1, 2, 3], "record.cat".into());
        let w = s.world.as_mut().unwrap();
        w.frames.add(7, super::super::frames::Frame::default());
        (w.dead, w.sprinting) = (true, true);
        let layout = w.layout;
        sent(&mut s);
        s.new_player();
        s.reset_world(layout, GameMode::Survival, false);
        let after = sent(&mut s);
        for p in [id::UPDATE_ATTRIBUTES, id::MOVEMENT_EFFECT, id::STOP_SOUND] {
            assert!(after.contains(&p), "{p}");
        }
        let w = s.world.as_ref().unwrap();
        assert!(w.frames.is_empty() && !w.dead && !w.sprinting);
        assert_eq!((w.me.flags, w.air), (0, entity::FULL_AIR));
    }
}
