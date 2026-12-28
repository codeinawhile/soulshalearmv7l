//! `BLOCKS_EDITED`: which chunks an edit reports and what they were, and a plugin that hears of
//! its own edits through the SDK.

use std::process::Command;
use std::sync::{Arc, Mutex};

use soulshale_abi::chunks::ChunkData;
use soulshale_abi::{BlockBox as Box3, BlockPos as Pos, Uuid, WorldHandle, status};
use soulshale_data::block::{BlockId, BlockState};
use soulshale_game::hooks::LentLevel;
use soulshale_game::level::{Level, WorldValues, update};
use soulshale_plugin::chunk::{ChunkRead as Read, ChunkSections, ChunkWrite as Write};
use soulshale_plugin::edit::EditSource as Source;
use soulshale_plugin::event::BlocksEditedEvent;
use soulshale_plugin::prelude::{ConcurrentPlugin, Load, Owner};
use soulshale_plugin::{ChunkCapture, Concurrent, Ctx, ErrorCode, event, scheduler};
use soulshale_plugin_host::api::chunks::{ChunkRead, ChunkWrite, SectionRead, SectionWrite};
use soulshale_plugin_host::api::{self, Owned, Subject, chunks as host_chunks};
use soulshale_plugin_host::{NoWorlds, PluginHost};
use soulshale_server_state::WorldId;
use soulshale_server_state::level::{LevelSetup, LevelState};

use super::*;
use crate::chunk_batch::{write_chunk, write_reported};
use crate::items::Stacks;
use crate::test_level::flat_level;
use crate::world_slots::{SlotRef, WorldSlots};

/// In chunk 0, 0 and section -4.
const CHEST: BlockPos = BlockPos::new(1, -56, 2);

fn state(name: &str) -> BlockState {
    BlockId::by_name(name).expect("a block").default_state()
}

/// Puts a chest with a stack of stone into the level.
fn place_chest(level: &mut Level) {
    level.set_block(CHEST, state("minecraft:chest"), update::ALL);
    let nbt = "{Items:[{Slot:0b,id:\"minecraft:stone\",count:64}]}";
    let nbt = soulshale_nbt::snbt::parse_compound(nbt).expect("snbt");
    assert_eq!(crate::block_spawn::merge_into(level, CHEST, &nbt), Ok(true));
}

/// What a captured chunk had at `at`: its state, its biome and how many stacks its block
/// entities hold.
fn was(before: &dyn ChunkCaptured, at: BlockPos) -> (BlockState, u32, usize) {
    let (mut palette, mut indices) = (vec![0u32; 4096], vec![0u16; 4096]);
    let mut biomes = vec![0u32; 4096];
    let mut read = ChunkRead {
        x: 0,
        z: 0,
        load: false,
        sections: vec![SectionRead {
            y: at.y >> 4,
            palette: &mut palette,
            palette_len: 0,
            indices: &mut indices,
            biomes: Some(&mut biomes),
        }],
        block_entities: Some(Vec::new()),
    };
    // Always in memory: a handler reads it without waiting.
    before.read(&mut read, false).expect("it reads");
    assert_eq!(
        BlockPos::new(read.x << 4, 0, read.z << 4).chunk(),
        at.chunk()
    );
    let stacks = read.block_entities.take().expect("asked for");
    let stacks = stacks.iter().map(|nbt| match nbt.get("Items") {
        Some(soulshale_nbt::Tag::List(items)) => items.0.len(),
        _ => 0,
    });
    let stacks = stacks.sum();
    drop(read);
    let [x, y, z] = [at.x, at.y, at.z].map(|c| usize::try_from(c & 15).expect("0 to 15"));
    let index = (y * 16 + z) * 16 + x;
    let state = palette[usize::from(indices[index])];
    let state = BlockState(u16::try_from(state).expect("a state"));
    (state, biomes[index], stacks)
}

fn seen(edited: &[EditedChunk]) -> Vec<(i32, i32, &[i32])> {
    edited.iter().map(|c| (c.x, c.z, &c.sections[..])).collect()
}

#[test]
fn a_box_reports_the_chunks_it_changed_as_they_were() {
    let mut level = flat_level();
    place_chest(&mut level);
    let (air, stone) = (state("minecraft:air"), state("minecraft:stone"));
    let set = |level: &mut Level, min, max, states: &dyn Fn(usize) -> Option<BlockState>| {
        let area = BlockBox { min, max };
        let mut edited = Vec::new();
        let states = (0..area.positions().count()).map(states);
        let count = set_box(level, area, states, update::ALL, Some(&mut edited));
        (count, edited)
    };
    // From section -4 up to -3, over the border to chunk 1, 0; every other block is left out.
    let (count, edited) = set(&mut level, [1, -56, 2], [16, -48, 2], &|i| {
        (i % 2 == 0).then_some(stone)
    });
    assert_eq!(count, 9 * 8);
    assert_eq!(seen(&edited), [(0, 0, &[-4, -3][..])]);
    let (count, edited) = set(&mut level, [1, -56, 2], [16, -48, 2], &|_| Some(stone));
    assert_eq!(count, 9 * 8);
    assert_eq!(
        seen(&edited),
        [(0, 0, &[-4, -3][..]), (1, 0, &[-4, -3][..])]
    );
    let next = BlockPos::new(16, -48, 2);
    assert_eq!(was(&*edited[0].before, CHEST), (stone, 0, 0));
    assert_eq!(was(&*edited[1].before, next).0, air);
    assert_eq!(level.block(next), stone);
    // Nothing changes, nothing is reported; nothing is where no chunk is loaded.
    assert_eq!(
        set(&mut level, [1, -56, 2], [16, -48, 2], &|_| Some(stone)).0,
        0
    );
    let (count, edited) = set(&mut level, [1, -56, 2], [1, -56, 2], &|_| Some(stone));
    assert_eq!((count, edited.len()), (0, 0));
    let (count, edited) = set(&mut level, [16_000, 0, 0], [16_100, 0, 0], &|_| Some(stone));
    assert_eq!((count, edited.len()), (0, 0));
    // A block entity is captured with what it holds at that moment.
    place_chest(&mut level);
    let (_, edited) = set(&mut level, [1, -56, 2], [1, -56, 2], &|_| Some(stone));
    let chest = state("minecraft:chest");
    assert_eq!(was(&*edited[0].before, CHEST), (chest, 0, 1));
    // An edit of another section does not copy the chest, and its capture is no whole chunk.
    place_chest(&mut level);
    let (_, edited) = set(&mut level, [1, -40, 2], [1, -40, 2], &|_| Some(stone));
    assert_eq!(seen(&edited), [(0, 0, &[-3][..])]);
    assert_eq!(was(&*edited[0].before, CHEST), (chest, 0, 0));
    assert_eq!(edited[0].before.nbt(), Err(status::UNSUPPORTED));
}

/// A write of chunk 0, 0 without blocks, with a section of `biomes` and block entity data.
fn write<'a>(biomes: Option<&'a [u32]>, entities: &[&str], replace: bool) -> ChunkWrite<'a> {
    ChunkWrite {
        x: 0,
        z: 0,
        load: false,
        update: false,
        sections: vec![SectionWrite {
            y: -3,
            palette: &[],
            indices: None,
            biomes,
        }],
        replace_block_entities: replace,
        block_entities: entities
            .iter()
            .map(|s| soulshale_nbt::snbt::parse_compound(s).expect("snbt"))
            .collect(),
    }
}

#[test]
fn a_write_of_biomes_or_block_entity_data_alone_is_an_edit() {
    let mut level = flat_level();
    place_chest(&mut level);
    let chest = state("minecraft:chest");
    let mut edit = |write: &ChunkWrite<'_>| {
        let (result, edited) = write_reported(&mut level, write, 2);
        (result, edited.map(|c| (was(&*c.before, CHEST), c.sections)))
    };
    let other = vec![1; 4096];
    let (result, edited) = edit(&write(Some(&other), &[], false));
    assert_eq!(result, Ok(0));
    // The chest is in another section: its data is not captured.
    assert_eq!(edited, Some(((chest, 0, 0), vec![-3])));
    assert_eq!(edit(&write(Some(&other), &[], false)), (Ok(0), None));

    // The data's section, not among those of the write.
    let empty = "{x:1,y:-56,z:2}";
    let (result, edited) = edit(&write(None, &[empty], true));
    assert_eq!((result, edited), (Ok(0), Some(((chest, 0, 1), vec![-4]))));
    for replace in [true, false] {
        assert_eq!(edit(&write(None, &[empty], replace)), (Ok(0), None));
    }
    let named = "{x:1,y:-56,z:2,CustomName:\"A\"}";
    let (result, edited) = edit(&write(None, &[named], false));
    assert_eq!((result, edited), (Ok(0), Some(((chest, 0, 0), vec![-4]))));

    // Refused whole: nothing is reported.
    let outside = "{x:17,y:-56,z:2}";
    let refused = edit(&write(Some(&[0; 4096]), &[outside], true));
    assert_eq!(refused, (Err(status::INVALID_ARGUMENT), None));
}

const WORLD: WorldHandle = WorldHandle {
    index: 0,
    generation: 1,
};

/// A level lent whole to the plugin's task, with the hooks of its world.
struct Whole<'a> {
    level: Level,
    hooks: &'a Hooks<'a>,
}

impl ReportsEdits for Whole<'_> {
    fn reports_edits(&self) -> bool {
        self.hooks.host.wants_edits()
    }

    fn report_edit(&mut self, source: &EditSource<'_>, chunks: &[EditedChunk]) {
        let world = HookWorld::of(&self.level);
        self.hooks.blocks_edited(world, source, chunks);
    }
}

impl Owned for Whole<'_> {
    fn handle(&self) -> WorldHandle {
        WORLD
    }

    fn owns(&self, subject: &Subject) -> bool {
        matches!(*subject, Subject::World(w) if w.index == WORLD.index)
    }
}

impl api::ChunksWrite for Whole<'_> {
    fn write_as(
        &mut self,
        _: WorldHandle,
        data: &mut ChunkData,
        source: &soulshale_abi::chunks::EditSource,
    ) -> api::Result<()> {
        // SAFETY: the records come from the plugin's call, their pointers valid for it.
        unsafe {
            let source = EditSource::of(source)?;
            host_chunks::write_batch(data, |write| {
                Ok(write_chunk(self, |w| Ok(&mut w.level), write, &source)?)
            })
        }
    }
}

impl api::BlocksWrite for Whole<'_> {
    fn set_box(
        &mut self,
        world: WorldHandle,
        area: Box3,
        states: &[u32],
        mode: u32,
    ) -> api::Result<u64> {
        let mut lent = LentLevel::of(&mut self.level);
        let mut view = self.hooks.lent_view(&mut lent);
        api::BlocksWrite::set_box(&mut view, world, area, states, mode)
    }

    fn set_box_as(
        &mut self,
        world: WorldHandle,
        area: Box3,
        states: &[u32],
        mode: u32,
        source: &soulshale_abi::blocks::EditSource,
    ) -> api::Result<u64> {
        let mut lent = LentLevel::of(&mut self.level);
        let mut view = self.hooks.lent_view(&mut lent);
        api::BlocksWrite::set_box_as(&mut view, world, area, states, mode, source)
    }
}

impl api::AdvancementsRead for Whole<'_> {}
impl api::AiRead for Whole<'_> {}
impl api::AiWrite for Whole<'_> {}
impl api::BlocksRead for Whole<'_> {}
impl api::BossBarsRead for Whole<'_> {}
impl api::BossBarsWrite for Whole<'_> {}
impl api::ChunksRead for Whole<'_> {}
impl api::CommandsWrite for Whole<'_> {}
impl api::EntitiesRead for Whole<'_> {}
impl api::EntitiesWrite for Whole<'_> {}
impl api::InventoriesRead for Whole<'_> {}
impl api::InventoriesWrite for Whole<'_> {}
impl api::MenuTargetsRead for Whole<'_> {}
impl api::MenuTargetsWrite for Whole<'_> {}
impl api::MenuStorageWrite for Whole<'_> {}
impl api::LootRead for Whole<'_> {}
impl api::PlayersRead for Whole<'_> {}
impl api::PlayersWrite for Whole<'_> {}
impl api::RaidsRead for Whole<'_> {}
impl api::RaidsWrite for Whole<'_> {}
impl api::FakePlayersWorld for Whole<'_> {}
impl api::RecipesRead for Whole<'_> {}
impl api::RecipesWrite for Whole<'_> {}
impl api::StructuresRead for Whole<'_> {}
impl api::StructuresWrite for Whole<'_> {}
impl api::WorldgenRead for Whole<'_> {}
impl api::WorldsRead for Whole<'_> {}
impl api::WorldsWrite for Whole<'_> {}

/// A plugin that edits the world in a task and hears of it; a failed check ends the process.
#[derive(Default)]
struct Editor {
    /// Each event: its number, cause and label, and the chunks with their sections.
    heard: Mutex<Vec<(u64, u32, String, Chunks)>>,
    kept: Mutex<Vec<ChunkCapture>>,
}

type Chunks = Vec<(i32, i32, Vec<i32>)>;

const EDIT: Uuid = Uuid::from_u128(1);
const UNDO: Uuid = Uuid::from_u128(2);
const PLAYER: Uuid = Uuid::from_u128(3);

fn pos(at: BlockPos) -> Pos {
    Pos {
        x: at.x,
        y: at.y,
        z: at.z,
    }
}

fn number(name: &str) -> soulshale_plugin::BlockState {
    soulshale_plugin::BlockState(u32::from(state(name).0))
}

/// The state in the read chunk at [`CHEST`].
fn at_chest(buf: &ChunkSections) -> Option<soulshale_plugin::BlockState> {
    buf.get(-4).expect("read").block((8 * 16 + 2) * 16 + 1)
}

impl ConcurrentPlugin for Editor {
    fn load(load: &mut Load<Self, Concurrent>) -> soulshale_plugin::Result<Self> {
        load.on::<event::BlocksEdited>()
            .nested()
            .handle(Editor::edited)?;
        Ok(Editor::default())
    }

    fn enable(&self, _: &Ctx<'_>) -> soulshale_plugin::Result<()> {
        scheduler::run_on(Owner::World(WORLD), 0, |ctx| {
            edits(ctx)?;
            println!("{EDITED}");
            Ok(())
        })?;
        Ok(())
    }

    fn disable(&self, _: &Ctx<'_>) -> soulshale_plugin::Result<()> {
        let heard = self.heard.lock().expect("heard");
        assert_eq!(
            *heard,
            [
                (1, 0, "/set".to_owned(), vec![(0, 0, vec![-4])]),
                (2, 1, "/undo".to_owned(), vec![(0, 0, vec![-4])]),
                (
                    3,
                    0,
                    String::new(),
                    vec![(0, 0, vec![-4]), (1, 0, vec![-4])]
                ),
            ]
        );
        // The chunk before the first edit, long after it.
        let kept = self.kept.lock().expect("kept");
        let plugin = soulshale_plugin::raw::plugin_id().expect("loaded");
        let before = kept.iter().map(|kept| {
            // `capture_read` is the server's, which this test has none of.
            let kept = host_chunks::take_capture(plugin, kept.handle())
                .expect("its own")
                .expect("held");
            was(&*kept, CHEST)
        });
        let of = |name| (state(name), 0);
        assert_eq!(
            before.take(3).map(|b| (b.0, b.2)).collect::<Vec<_>>(),
            [
                (state("minecraft:chest"), 1),
                of("minecraft:stone"),
                of("minecraft:dirt")
            ]
        );
        println!("{CHECKED}");
        Ok(())
    }
}

impl Editor {
    fn edited(&self, ctx: &Ctx<'_>, e: &mut BlocksEditedEvent<'_>) -> soulshale_plugin::Result<()> {
        assert_eq!(e.plugin(), "editor");
        let (id, of) = match e.cause() {
            1 => (UNDO, EDIT),
            _ if e.label().is_empty() => (Uuid::NIL, Uuid::NIL),
            _ => (EDIT, Uuid::NIL),
        };
        assert_eq!(e.edit().to_u128(), id.to_u128());
        assert_eq!(e.of().to_u128(), of.to_u128());
        let world = ctx.world(e.world());
        let mut chunks = Chunks::new();
        for chunk in e.edited() {
            chunks.push((chunk.x(), chunk.z(), chunk.sections().to_vec()));
            // The world is the one after the edit.
            let mut buf = ChunkSections::new();
            let sections = chunk.sections().iter().copied();
            world.read_chunk(chunk.x(), chunk.z(), sections, Read::new(), &mut buf)?;
            if chunk.x() == 0 {
                let now = ["minecraft:stone", "minecraft:dirt", "minecraft:stone"];
                let event = usize::try_from(e.number() - 1).expect("few");
                assert_eq!(at_chest(&buf), Some(number(now[event])));
            }
            self.kept
                .lock()
                .expect("kept")
                .push(chunk.before().share()?);
        }
        let named = (e.number(), e.cause(), e.label().to_owned(), chunks);
        self.heard.lock().expect("heard").push(named);

        // A bulk write is refused, whatever the world's queue would take.
        let mut buf = ChunkSections::new();
        buf.section(-4).fill(number("minecraft:stone"));
        let source = Source::edit(EDIT);
        let refused = world.write_chunk(0, 0, &mut buf, Write::new().source(source));
        assert_eq!(refused.expect_err("refused").code(), ErrorCode::WrongOwner);
        let area = Box3 {
            min: pos(CHEST),
            max: pos(CHEST),
        };
        let refused = world.set_blocks_as(area, &[0], &source);
        assert_eq!(refused.expect_err("refused").code(), ErrorCode::WrongOwner);
        Ok(())
    }
}

fn edits(ctx: &Ctx<'_>) -> soulshale_plugin::Result<()> {
    let world = ctx.world(WORLD);
    let area = Box3 {
        min: pos(CHEST),
        max: pos(CHEST),
    };
    let stone = number("minecraft:stone").0;
    let edit = Source::edit(EDIT).player(PLAYER).label("/set");
    // Refused before anything changes.
    let refused = world.set_blocks_as(area, &[stone], &edit.label("two\nlines"));
    let refused = refused.expect_err("refused").code();
    assert_eq!(refused, ErrorCode::InvalidArgument);
    assert_eq!(world.set_blocks_as(area, &[stone], &edit)?, 1);
    let mut buf = ChunkSections::new();
    let section = buf.section(-4);
    section.fill(soulshale_plugin::BlockState::NONE);
    let index = section.palette_index(number("minecraft:dirt"))?;
    section.indices_mut().expect("indices")[(8 * 16 + 2) * 16 + 1] = index;
    let undo = Source::undo(UNDO, EDIT).label("/undo");
    let refused = world.write_chunk(0, 0, &mut buf, Write::new().source(undo.label("\u{7f}")));
    let refused = refused.expect_err("refused").code();
    assert_eq!(refused, ErrorCode::InvalidArgument);
    assert_eq!(
        world.write_chunk(0, 0, &mut buf, Write::new().source(undo))?,
        1
    );
    let area = Box3 {
        min: pos(CHEST),
        max: Pos { x: 16, ..area.max },
    };
    assert_eq!(world.set_blocks(area, &[stone; 16])?, 16);
    // Nothing changes, nothing is heard.
    assert_eq!(world.set_blocks(area, &[stone; 16])?, 0);
    Ok(())
}

const MANIFEST: &str = r#"
id = "editor"
name = "editor"
version = "1.0.0"
api = "1.0"
library = "editor"
threading = "concurrent"
"#;

extern "C" fn entry() -> *const soulshale_abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Editor>>()
}

/// Set in the child process of the test.
const CHILD: &str = "SOULSHALE_BULK_EDITS_TEST";
/// Printed once every edit was made and once what was heard is right.
const EDITED: &str = "every edit was made";
const CHECKED: &str = "every edit was heard";

/// Prints what the host logs: a plugin's failed check ends there.
struct Print;

impl log::Log for Print {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        println!("{}", record.args());
    }

    fn flush(&self) {}
}

/// In the child process: the plugin's task on a level, then an apply point of its world.
fn run_editor() {
    log::set_logger(&Print).expect("the only logger");
    log::set_max_level(log::LevelFilter::Info);
    let dir = std::env::temp_dir().join(format!("soulshale-bulk-edits-{}", std::process::id()));
    let writer = soulshale_storage::writer::FileWriter::start().expect("writer");
    let setup = LevelSetup {
        level_name: "world".to_owned(),
        game_type: 0,
        hardcore: false,
        spawn: (soulshale_base::Vec3::ZERO, 0.0),
        values: soulshale_server_state::world_values::ValuesSetup::default(),
    };
    let difficulty = soulshale_game::survival::Difficulty::Easy;
    let saved = LevelState::load(&dir, None, difficulty, &setup, writer);
    let random = soulshale_game::random_sequences::RandomSequences::new(0);
    let systems = soulshale_command_exec::systems::GameSystems::new(
        dir,
        2,
        Arc::new(std::sync::Mutex::new(random)),
    );
    let (host, stacks) = (PluginHost::empty(), Stacks::default());
    let (values, tags) = (WorldValues::default(), systems.shared_tags());
    let slot = WorldSlots::default().open(WorldId(0), "overworld", WORLD.generation);
    let dimensions = soulshale_server_state::dimensions::Dimensions::vanilla();
    let hooks = Hooks {
        packet_frame: None,
        host: &host,
        world: WORLD.index,
        generation: WORLD.generation,
        stacks: &stacks,
        spawn: saved.spawn_reader(),
        own_spawn: None,
        values: &values,
        slot: SlotRef::Borrowed(&slot),
        tags: &tags,
        dimensions: &dimensions,
    };
    host.load_linked(MANIFEST, entry).expect("the plugin loads");
    host.enable_all(&mut NoWorlds);
    let mut level = flat_level();
    place_chest(&mut level);
    let mut world = Whole {
        level,
        hooks: &hooks,
    };
    host.run_world_tasks(&mut world, 1);
    let mut level = world.level;
    // The view of the event has the world's queue of writes and makes none itself.
    let mut view = hooks.view(HookWorld::of(&level));
    let queue = view.write_behind().map(std::ptr::from_ref);
    assert_eq!(queue, Some(std::ptr::from_ref(&slot.writes)));
    let gold = u32::from(state("minecraft:gold_block").0);
    let set = api::BlocksWrite::set(&mut view, WORLD, pos(CHEST), gold, 0);
    assert_eq!(set.map_err(|e| e.code), Err(status::WRONG_OWNER));
    // At an apply point the queue is not lent, and an edit made there reports all the same.
    let mut lent = LentLevel::of(&mut level);
    let mut view = hooks.lent_view(&mut lent);
    view.behind = None;
    assert!(view.reports_edits());
    view.report_edit(&EditSource::NONE, &[]);
    host.disable_all(&mut NoWorlds);
}

/// The SDK keeps one host per process: the plugin runs in a process of its own.
#[test]
fn a_plugin_hears_of_bulk_edits_through_the_sdk() {
    if std::env::var_os(CHILD).is_some() {
        return run_editor();
    }
    let name = "bulk_edits::tests::a_plugin_hears_of_bulk_edits_through_the_sdk";
    let output = Command::new(std::env::current_exe().expect("this test"))
        .args(["--exact", name, "--nocapture"])
        .env(CHILD, "1")
        .output()
        .expect("the test runs again");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && text.contains(EDITED) && text.contains(CHECKED),
        "{text}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
