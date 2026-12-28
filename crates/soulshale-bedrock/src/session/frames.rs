//! Item frames: entities in Java, blocks on Bedrock whose block actor holds the framed item.

use rustc_hash::{FxHashMap, FxHashSet};
use soulshale_data::block::BlockState;
use soulshale_protocol::codec::Reader;
use soulshale_protocol::components::ids;
use soulshale_protocol::item::ItemStack;

use super::Session;
use super::leftovers::inside;
use crate::entity;
use crate::nbt::Compound;
use crate::packets::{self as bp, id};

/// One Java item frame.
#[derive(Debug, Default)]
pub(super) struct Frame {
    block: [i32; 3],
    /// Java 3D direction.
    direction: u8,
    glow: bool,
    /// The framed item as the block actor's `Item`.
    item: Option<Compound>,
    /// The id of a framed map.
    map: Option<i32>,
    /// Java's rotation, 0-7.
    rotation: u8,
}

impl Frame {
    /// An empty frame.
    pub(super) fn new(block: [i32; 3], direction: u8, glow: bool) -> Self {
        Self {
            block,
            direction,
            glow,
            ..Self::default()
        }
    }

    /// The block actor. Java turns items by 45 degrees a step, maps by 90.
    fn actor(&self) -> Vec<u8> {
        let [x, y, z] = self.block;
        let mut c = Compound::default();
        let id = if self.glow {
            "GlowItemFrame"
        } else {
            "ItemFrame"
        };
        c.string("id", id)
            .int("x", x)
            .int("y", y)
            .int("z", z)
            .byte("isMovable", 1);
        if let Some(item) = &self.item {
            let degrees = if self.map.is_some() {
                u16::from(self.rotation % 4).wrapping_mul(90)
            } else {
                u16::from(self.rotation % 8).wrapping_mul(45)
            };
            c.compound("Item", item)
                .float("ItemDropChance", 1.0)
                .float("ItemRotation", f32::from(degrees));
        }
        c.root()
    }
}

/// The item frames the client has. Java hangs several in one block, Bedrock shows one of them.
#[derive(Debug, Default)]
pub(super) struct Frames {
    /// By Java entity id.
    all: FxHashMap<i32, Frame>,
    /// The shown one of a block: uses and hits of the frame block go to it.
    shown: FxHashMap<[i32; 3], i32>,
}

impl Frames {
    /// The Java entity id of the frame shown at `pos`.
    pub(super) fn at(&self, pos: [i32; 3]) -> Option<i32> {
        self.shown.get(&pos).copied()
    }

    pub(super) fn add(&mut self, id: i32, frame: Frame) {
        self.remove(id);
        self.shown.insert(frame.block, id);
        self.all.insert(id, frame);
    }

    /// Removes a frame; its block if it was the shown one. Another one there is shown now.
    fn remove(&mut self, id: i32) -> Option<[i32; 3]> {
        let block = self.all.remove(&id)?.block;
        if self.at(block) != Some(id) {
            return None;
        }
        self.shown.remove(&block);
        if let Some((&other, _)) = self.all.iter().find(|(_, f)| f.block == block) {
            self.shown.insert(block, other);
        }
        Some(block)
    }

    /// The ids of the framed maps.
    pub(super) fn maps(&self) -> FxHashSet<i32> {
        self.all.values().filter_map(|f| f.map).collect()
    }

    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.all.is_empty() && self.shown.is_empty()
    }
}

/// The map id of a framed map.
fn map_id(item: &ItemStack) -> Option<i32> {
    let raw = item
        .component(ids::MAP_ID)
        .filter(|_| item.item == soulshale_data::item::ids::FILLED_MAP.0)?;
    Reader::new(raw).varint().ok()
}

/// Whether a block fills its whole space: a frame in it is not seen.
fn covers(state: u32) -> bool {
    u16::try_from(state)
        .ok()
        .map(BlockState)
        .is_some_and(|s| s.is_valid() && s.collision_shape() == [[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]])
}

impl Session {
    /// New entity data of a frame.
    pub(super) fn frame_data(&mut self, entity: i32, data: &entity::Data) {
        let items = self.version.palette.items();
        let Some(f) = self
            .world
            .as_mut()
            .and_then(|w| w.frames.all.get_mut(&entity))
        else {
            return;
        };
        if let Some(item) = &data.frame_item {
            f.item = items.framed(item, &self.enchantments);
            f.map = map_id(item);
        }
        if let Some(r) = data.frame_rotation {
            f.rotation = u8::try_from(r.rem_euclid(8)).unwrap_or(0);
        }
        if let Some(d) = data.frame_direction {
            f.direction = d;
        }
        let block = f.block;
        if self.world.as_ref().and_then(|w| w.frames.at(block)) == Some(entity) {
            self.show_frame(block);
        }
    }

    /// Sends the frame block at `pos` and its content, if there is one to see.
    pub(super) fn show_frame(&mut self, pos: [i32; 3]) -> bool {
        let Some(f) = self
            .world
            .as_ref()
            .and_then(|w| w.frames.all.get(&w.frames.at(pos)?))
        else {
            return false;
        };
        if self.blocks.get(pos).is_some_and(covers) {
            return false;
        }
        let palette = self.version.palette;
        let block = palette.frame_block(f.glow, f.map.is_some(), f.direction);
        let actor = bp::block_actor_data(pos, &f.actor());
        self.send(id::UPDATE_BLOCK, &bp::update_block(pos, block, 0));
        self.send(id::BLOCK_ACTOR_DATA, &actor);
        true
    }

    /// The frames of a chunk that was sent (again).
    pub(super) fn show_chunk_frames(&mut self, chunk: (i32, i32)) {
        let shown = self.world.iter().flat_map(|w| w.frames.shown.keys());
        let here: Vec<_> = shown.copied().filter(|&p| inside(p, chunk)).collect();
        for pos in here {
            self.show_frame(pos);
        }
    }

    /// A frame is gone: the block it hung in shows again, or another frame there.
    pub(super) fn frame_gone(&mut self, entity: i32) {
        let Some(pos) = self.world.as_mut().and_then(|w| w.frames.remove(entity)) else {
            return;
        };
        let state = self.blocks.get(pos).unwrap_or(0);
        self.block_update(pos, state);
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "tests build input by hand"
)]
mod tests {
    use super::*;
    use crate::session::footing::tests::view;
    use crate::session::skins::tests::session;
    use soulshale_protocol::SharedPacket;
    use soulshale_protocol::packets::play::clientbound::{AddEntity, SetEntityData};
    use soulshale_protocol::types::{LpVec3, RawBytes, Uuid, Vec3};

    const POS: [i32; 3] = [5, 70, 5];

    /// The runtime ids of the blocks and the block actors sent for [`POS`] since the last call.
    fn sent(s: &mut Session) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
        let held = std::mem::take(&mut s.held);
        let of = |kind| {
            let of_kind = held.iter().filter(move |(p, _)| *p == kind);
            of_kind.map(|(_, b)| b.clone()).collect()
        };
        (of(id::UPDATE_BLOCK), of(id::BLOCK_ACTOR_DATA))
    }

    fn add(s: &mut Session, entity_id: i32) {
        let zero = Vec3 {
            x: 0.0,
            y: 0.0,
            z: 0.0,
        };
        let packet = AddEntity {
            entity_id,
            uuid: Uuid(7),
            entity_type: i32::from(soulshale_data::entity::ids::GLOW_ITEM_FRAME.0),
            position: Vec3 {
                x: 5.5,
                y: 70.5,
                z: 5.03,
            },
            movement: LpVec3(zero),
            x_rot: 0,
            y_rot: 0,
            y_head_rot: 0,
            data: 3,
        };
        s.java_packet(SharedPacket::of(&packet).body());
    }

    fn data(s: &mut Session, entity_id: i32, items: Vec<u8>) {
        let items = RawBytes([items, vec![0xff]].concat());
        s.java_packet(SharedPacket::of(&SetEntityData { entity_id, items }).body());
    }

    /// Entity data: the framed item (index 9).
    fn holding(item: &ItemStack) -> Vec<u8> {
        use soulshale_protocol::codec::Encode;
        let mut out = vec![9, 7];
        item.encode(&mut out);
        out
    }

    fn block(s: &Session, map: bool) -> Vec<u8> {
        bp::update_block(POS, s.version.palette.frame_block(true, map, 3), 0)
    }

    fn turned(actor: &[u8]) -> f32 {
        let name = b"ItemRotation";
        let at = actor.windows(12).position(|w| w == name).unwrap();
        let value = actor[at..].strip_prefix(name).unwrap();
        f32::from_le_bytes(*value.first_chunk().unwrap())
    }

    #[test]
    fn a_frame_shows_its_item_or_map_and_its_rotation() {
        let mut s = session();
        add(&mut s, 9);
        let (blocks, actors) = sent(&mut s);
        assert_eq!(blocks, [block(&s, false)]);
        let has =
            |actor: &[u8], text: &str| actor.windows(text.len()).any(|w| w == text.as_bytes());
        assert!(has(&actors[0], "GlowItemFrame") && !has(&actors[0], "Item\x04"));

        let mut sword = ItemStack::new(soulshale_data::item::ids::DIAMOND_SWORD.0, 1);
        sword.set_component(ids::ENCHANTMENT_GLINT_OVERRIDE, Box::new([1]));
        data(&mut s, 9, holding(&sword));
        data(&mut s, 9, vec![10, 1, 3]);
        let (_, actors) = sent(&mut s);
        assert!(has(&actors[0], "minecraft:diamond_sword") && has(&actors[0], "ench"));
        assert_eq!((turned(&actors[0]), turned(&actors[1])), (0.0, 135.0));

        let mut map = ItemStack::new(soulshale_data::item::ids::FILLED_MAP.0, 1);
        map.set_component(ids::MAP_ID, Box::new([5]));
        data(&mut s, 9, holding(&map));
        let (blocks, actors) = sent(&mut s);
        assert_eq!(blocks, [block(&s, true)]);
        // A long tag of network NBT: the zigzag VarInt of 5.
        assert!(has(&actors[0], "\x04\x08map_uuid\x0a"));
        assert_eq!(turned(&actors[0]), 270.0);
        assert!(s.world.as_ref().unwrap().frames.maps().contains(&5));

        data(&mut s, 9, holding(&ItemStack::default()));
        let (blocks, actors) = sent(&mut s);
        assert_eq!(blocks, [block(&s, false)]);
        assert!(!has(&actors[0], "ItemRotation"));
    }

    #[test]
    fn a_frame_stays_until_its_entity_goes() {
        let mut s = session();
        s.blocks = view(&[]);
        add(&mut s, 9);
        add(&mut s, 10);
        sent(&mut s);
        let stone = soulshale_data::block::BlockId::by_name("minecraft:stone").unwrap();
        s.block_update(POS, u32::from(stone.default_state().0));
        assert!(sent(&mut s).1.is_empty(), "covered");
        s.block_update(POS, 0);
        let (blocks, actors) = sent(&mut s);
        assert_eq!((blocks.last(), actors.len()), (Some(&block(&s, false)), 1));
        s.show_chunk_frames((0, 0));
        assert_eq!(sent(&mut s).1.len(), 1);
        s.show_chunk_frames((1, 0));
        assert_eq!(sent(&mut s).1.len(), 0);
        // The second one in the block takes over.
        s.remove_entities(&[10]);
        assert_eq!(sent(&mut s).1.len(), 1);
        s.remove_entities(&[9]);
        let (blocks, actors) = sent(&mut s);
        assert!(!blocks.contains(&block(&s, false)) && actors.is_empty());
        assert!(s.world.as_ref().unwrap().frames.is_empty());
    }
}
