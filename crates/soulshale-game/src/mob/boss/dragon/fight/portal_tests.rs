//! What plugins hear of the End's exit portal (`PORTAL_CREATE`) and what cancelling it leaves.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::super::sim_tests::World;
use super::*;
use crate::block::Behaviours;
use crate::hooks::codes::portal_kind;
use crate::hooks::{Event, EventKind, GameHooks, HookWorld};
use crate::level::tests::level_with;
use soulshale_chunk::ProtoChunk;
use soulshale_chunk::slots::{ChunkGenerator, ChunkStatus, FlatGenerator, Neighbours};
use soulshale_data::block::BlockState;

/// The dragon of the fights here.
const DRAGON: u128 = 0xD4A6;

/// The top of the column with the portal, above everything the tests place: the egg goes there.
const TOP: i32 = -40;

/// A block with its state.
type Block = (BlockPos, BlockState);

/// One `PORTAL_CREATE`.
struct Asked {
    pos: BlockPos,
    entity: u128,
    kind: u32,
    /// The listed blocks with what they become.
    blocks: Vec<Block>,
    /// The arena while the handler ran.
    arena: Vec<Block>,
}

impl Asked {
    fn open(&self) -> bool {
        self.blocks
            .iter()
            .any(|(_, s)| s.block() == ids::END_PORTAL)
    }
}

#[derive(Default)]
struct Plugin {
    cancel: AtomicBool,
    asked: Mutex<Vec<Asked>>,
}

impl GameHooks for Plugin {
    fn wants(&self, kind: EventKind) -> bool {
        kind == EventKind::PortalCreate
    }

    fn event(&self, world: HookWorld<'_>, event: &mut Event) {
        let number = |n: &str| n.parse::<i32>().unwrap();
        let blocks = event.text.split(';').map(|entry| {
            let n: Vec<i32> = entry.split(',').map(number).collect();
            let state = BlockState(n[3].try_into().unwrap());
            (BlockPos::new(n[0], n[1], n[2]), state)
        });
        self.asked.lock().unwrap().push(Asked {
            pos: event.pos,
            entity: event.entity,
            kind: event.cause,
            blocks: blocks.collect(),
            arena: arena(world.level.expect("the handlers can read the level")),
        });
        event.cancelled = self.cancel.load(Ordering::Relaxed);
    }
}

/// The blocks around the exit portal of the flat test world.
fn arena(level: &Level) -> Vec<Block> {
    let at = |x, z| (-64..TOP).map(move |y| BlockPos::new(x, y, z));
    (-6..=6)
        .flat_map(|x| (-6..=6).flat_map(move |z| at(x, z)))
        .map(|p| (p, level.block(p)))
        .collect()
}

/// The flat world with the heights of the portal's column filled (the test block facts know no
/// motion blocking blocks).
struct RaisedGenerator(FlatGenerator);

impl ChunkGenerator for RaisedGenerator {
    fn new_chunk(&self, pos: ChunkPos) -> ProtoChunk {
        let mut chunk = self.0.new_chunk(pos);
        for (kind, y) in [
            (HeightmapKind::MotionBlocking, TOP),
            (HeightmapKind::MotionBlockingNoLeaves, -60),
        ] {
            if let Some(map) = chunk.chunk.heightmaps_mut().get_mut(kind) {
                map.set(0, 0, (y + 64).cast_unsigned());
            }
        }
        chunk
    }

    fn generate(&self, status: ChunkStatus, targets: &mut [ProtoChunk], n: &mut Neighbours<'_>) {
        self.0.generate(status, targets, n);
    }
}

/// A fight on a flat world with a plugin that listens.
struct Arena {
    w: World,
    fight: DragonFight,
    plugin: Arc<Plugin>,
}

impl Arena {
    fn new(cancel: bool) -> Arena {
        let mut w = World::new();
        w.level = level_with(Behaviours::vanilla(), |info| {
            Arc::new(RaisedGenerator(FlatGenerator::classic(info)))
        });
        for (x, z) in [(-1, -1), (-1, 0), (0, -1), (0, 0)] {
            w.level.load_chunk(ChunkPos::new(x, z));
        }
        let plugin = Arc::new(Plugin::default());
        plugin.cancel.store(cancel, Ordering::Relaxed);
        w.level.set_hooks(plugin.clone());
        let mut fight = DragonFight::new(None, 0, &mut LegacyRandom::new(1));
        fight.dragon_uuid = Some(DRAGON);
        Arena { w, fight, plugin }
    }

    /// One whose dragon died before, with its open portal or without one.
    fn after_a_kill(cancel: bool) -> Arena {
        let mut a = Arena::new(cancel);
        a.kill();
        a.asked();
        a
    }

    fn cancel(&self, cancel: bool) {
        self.plugin.cancel.store(cancel, Ordering::Relaxed);
    }

    fn asked(&self) -> Vec<Asked> {
        std::mem::take(&mut *self.plugin.asked.lock().unwrap())
    }

    fn only_asked(&self) -> Asked {
        let mut asked = self.asked();
        assert_eq!(asked.len(), 1, "one event for one podium");
        asked.remove(0)
    }

    fn arena(&self) -> Vec<Block> {
        arena(&self.w.level)
    }

    fn kill(&mut self) {
        let killed = DragonEvent::Killed { uuid: DRAGON };
        let fight = &mut self.fight;
        self.w
            .with_level(|level, env, cx| fight.handle(level, env, cx, killed));
    }

    /// Puts four crystals around the portal's place and lets them respawn the dragon.
    fn respawn(&mut self) {
        let center = self.fight.exit_portal.expect("the place is known");
        for (uuid, dir) in (1..).zip(live::HORIZONTAL) {
            let p = center.offset(0, 1, 0);
            let p = p.relative(dir).relative(dir).relative(dir);
            let at = Vec3::new(f64::from(p.x) + 0.5, f64::from(p.y), f64::from(p.z) + 0.5);
            let new = soulshale_world::entity::NewEntity::new(
                soulshale_data::entity::ids::END_CRYSTAL,
                self.w.level.network_ids().next(),
                uuid,
                at,
            );
            let crystal = SpecialData::EndCrystal(Box::default());
            self.w.level.entities.spawn_special(None, new, crystal);
        }
        self.fight.try_respawn(&mut self.w.level);
        assert_eq!(self.fight.respawn_stage, Some(RespawnStage::Start));
    }

    /// The fight ticks as in a running world until its first scan is done.
    fn enter(&mut self) {
        crate::block::spawner_tests::add_player(
            &mut self.w.level,
            Vec3::new(8.5, -60.0, 8.5),
            soulshale_config::GameMode::Survival,
        );
        self.tick(40);
        assert!(!self.fight.needs_state_scanning);
    }

    fn tick(&mut self, ticks: usize) {
        for _ in 0..ticks {
            self.w.tick_fight(&mut self.fight);
            crate::level::tests::tick(&mut self.w.level);
        }
    }

    fn has(&self, block: soulshale_data::block::BlockId) -> bool {
        self.arena().iter().any(|(_, s)| s.block() == block)
    }
}

/// The event came before anything changed, and `after` is the arena before with exactly the
/// blocks it listed, each once.
fn assert_lists_all(asked: &Asked, before: &[Block], after: &[Block]) {
    assert!(asked.arena == before, "something changed before the event");
    let mut expected = before.to_vec();
    for (i, &(pos, state)) in asked.blocks.iter().enumerate() {
        assert!(asked.blocks[..i].iter().all(|(p, _)| *p != pos), "{pos:?}");
        let block = expected.iter_mut().find(|(p, _)| *p == pos);
        block.expect("a block of the arena").1 = state;
    }
    for (expected, after) in expected.iter().zip(after) {
        assert_eq!(expected, after);
    }
}

#[test]
fn the_first_scan_asks_for_the_closed_podium() {
    let mut a = Arena::new(false);
    let before = a.arena();
    a.fight.scan_state(&mut a.w.level);
    let asked = a.only_asked();
    assert!(!asked.open());
    assert_eq!((asked.kind, asked.entity), (portal_kind::END, 0));
    let center = a.fight.exit_portal.unwrap();
    assert_eq!(asked.pos, center.offset(-3, -1, -3));
    assert_lists_all(&asked, &before, &a.arena());
    assert!(portal::portal_frame_at(&a.w.level, center));
}

#[test]
fn a_cancelled_first_podium_is_not_tried_again_after_a_restart() {
    let mut a = Arena::new(true);
    a.enter();
    assert!(!a.only_asked().open());
    assert!(!a.has(ids::WALL_TORCH));
    let place = a.fight.exit_portal;
    assert!(place.is_some());
    // The next start reads the saved fight.
    a.cancel(false);
    a.fight = DragonFight::new(Some(&a.fight.save()), 0, &mut LegacyRandom::new(1));
    a.tick(40);
    assert!(a.asked().is_empty() && !a.has(ids::WALL_TORCH));
    assert_eq!(a.fight.exit_portal, place);
}

#[test]
fn a_kill_asks_for_the_open_portal_with_the_dragon() {
    let mut a = Arena::new(false);
    let before = a.arena();
    a.kill();
    let asked = a.only_asked();
    assert!(asked.open());
    assert_eq!((asked.kind, asked.entity), (portal_kind::END, DRAGON));
    assert_lists_all(&asked, &before, &a.arena());
}

#[test]
fn a_cancelled_portal_leaves_gateway_and_egg_and_can_be_asked_for_again() {
    let mut a = Arena::new(true);
    let gateways = a.fight.gateways.len();
    a.kill();
    assert_eq!(a.asked().len(), 1);
    assert!(a.fight.dragon_killed && a.fight.previously_killed);
    assert_eq!(a.fight.gateways.len(), gateways - 1);
    let egg = a.w.level.block(BlockPos::new(0, TOP, 0));
    assert_eq!(egg.block(), ids::DRAGON_EGG);
    assert!(!a.has(ids::END_PORTAL) && !a.has(ids::WALL_TORCH));
    // Four crystals around the place the portal would have respawn the dragon.
    a.cancel(false);
    a.respawn();
    let asked = a.only_asked();
    assert!(!asked.open());
    assert_eq!(asked.entity, 0);
    assert!(a.has(ids::WALL_TORCH));
}

#[test]
fn a_respawn_asks_before_it_clears_the_old_podium() {
    let mut a = Arena::after_a_kill(false);
    let before = a.arena();
    a.respawn();
    let asked = a.only_asked();
    assert!(!asked.open());
    assert_eq!((asked.kind, asked.entity), (portal_kind::END, 0));
    assert_lists_all(&asked, &before, &a.arena());

    // Cancelled, the old podium stays, and the respawn goes on.
    let mut a = Arena::after_a_kill(false);
    a.cancel(true);
    let before = a.arena();
    a.respawn();
    assert_eq!(a.asked().len(), 1);
    assert_eq!(a.arena(), before);
}

#[test]
fn a_respawn_lists_the_old_frames_it_clears_elsewhere() {
    let mut a = Arena::after_a_kill(false);
    // The fight knows another place than the frame's, and a second frame touches the first.
    let known = a.fight.exit_portal.unwrap();
    portal::place_podium(&mut a.w.level, known.offset(0, 4, 0), true);
    portal::place_podium(&mut a.w.level, known.offset(0, 12, 0), true);
    a.fight.exit_portal = Some(known.offset(0, 7, 0));
    let before = a.arena();
    a.respawn();
    let asked = a.only_asked();
    let cleared = |(_, s): &&Block| s.block() == ids::END_STONE;
    assert!(asked.blocks.iter().filter(cleared).count() > 40);
    assert_lists_all(&asked, &before, &a.arena());
}

#[test]
fn an_aborted_respawn_asks_for_the_open_portal() {
    for cancel in [false, true] {
        let mut a = Arena::after_a_kill(false);
        a.respawn();
        a.asked();
        a.cancel(cancel);
        let before = a.arena();
        a.fight.abort_respawn(&mut a.w.level);
        let asked = a.only_asked();
        assert!(asked.open());
        assert_eq!((asked.kind, asked.entity), (portal_kind::END, 0));
        assert_eq!(a.fight.respawn_stage, None);
        if cancel {
            assert_eq!(a.arena(), before);
        } else {
            assert_lists_all(&asked, &before, &a.arena());
        }
    }
}

#[test]
fn a_podium_a_plugin_places_asks_nobody() {
    let mut a = Arena::new(true);
    assert!(
        a.fight
            .plugin_act(&mut a.w.level, PluginAct::GeneratePortal(true))
    );
    assert!(a.asked().is_empty());
    assert!(a.has(ids::END_PORTAL));
}
