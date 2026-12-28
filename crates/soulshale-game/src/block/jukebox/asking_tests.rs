//! What plugins hear of a jukebox that swaps its disc with the chest above, and that every disc
//! is there exactly once whatever they do meanwhile.

use std::sync::{Arc, Mutex};

use soulshale_base::BlockPos;
use soulshale_data::block::{BlockId, ids};
use soulshale_data::item::{ItemId, ids as items};

use super::{jukebox, set_the_item};
use crate::block::container::items_mut;
use crate::hooks::{Event, EventItems, EventKind, GameHooks, LentLevel};
use crate::item::ItemStack;
use crate::level::tests::flat_level;
use crate::level::{Level, update};

const JUKEBOX: BlockPos = BlockPos::new(4, -59, 4);
const CHEST: BlockPos = BlockPos::new(4, -58, 4);
const HOPPER: BlockPos = BlockPos::new(4, -60, 4);
/// Where a handler puts the disc it takes.
const ELSEWHERE: BlockPos = BlockPos::new(8, -59, 4);
/// The slot of the chest with the disc.
const SLOT: usize = 3;
const INSIDE: ItemId = items::MUSIC_DISC_13;
const ABOVE: ItemId = items::MUSIC_DISC_CAT;

/// An event: the tick, the item and its count, the heights it goes from and to, and whether the
/// source acts.
type Asked = (i64, u16, i32, (f64, f64), i64);

type Handler = fn(&mut Level, &mut Event);

/// Notes every event and runs the handler in the event with its index.
struct Listener {
    at: usize,
    handler: Handler,
    /// Writes to the slots of the chest wait.
    waits: bool,
    asked: Mutex<Vec<Asked>>,
}

impl GameHooks for Listener {
    fn wants(&self, kind: EventKind) -> bool {
        kind == EventKind::InventoryMoveItem
    }

    fn event_level(&self, lent: &mut LentLevel<'_>, event: &mut Event) {
        let EventItems::One(stack) = event.item.clone() else {
            panic!("not one stack");
        };
        let index = {
            let mut asked = self.asked.lock().expect("asked");
            asked.push((
                lent.level.game_time(),
                stack.item,
                stack.count,
                (event.from.pos[1], event.to.pos[1]),
                event.value,
            ));
            asked.len() - 1
        };
        if index % 2 == self.at {
            (self.handler)(lent.level, event);
        }
    }

    fn slots_wait(&self, pos: BlockPos) -> bool {
        self.waits && pos == CHEST
    }
}

fn place(level: &mut Level, pos: BlockPos, block: BlockId) {
    level.set_block(pos, block.default_state(), update::ALL);
}

fn put(level: &mut Level, pos: BlockPos, slot: usize, stack: ItemStack) {
    items_mut(level, pos).expect("container")[slot] = stack;
}

/// A disc with a song of ten seconds of its own (the test data has no songs).
fn disc(item: ItemId) -> ItemStack {
    let mut song = vec![0, 1, 8, 0, 1, b'x'];
    song.extend_from_slice(&10.0f32.to_be_bytes());
    song.push(7);
    let mut disc = ItemStack::new(item.0, 1);
    disc.set_component(
        soulshale_protocol::components::ids::JUKEBOX_PLAYABLE,
        song.into(),
    );
    disc
}

/// A jukebox that holds `inside`, under a chest with a disc.
fn playlist(inside: ItemStack) -> Level {
    let mut level = flat_level();
    level.set_game_data(Some(crate::menu::tests::install_data()));
    place(&mut level, ELSEWHERE, ids::CHEST);
    place(&mut level, JUKEBOX, ids::JUKEBOX);
    set_the_item(&mut level, JUKEBOX, inside);
    place(&mut level, CHEST, ids::CHEST);
    put(&mut level, CHEST, SLOT, disc(ABOVE));
    level
}

fn listen(level: &mut Level, at: usize, handler: Handler, waits: bool) -> Arc<Listener> {
    let listener = Arc::new(Listener {
        at,
        handler,
        waits,
        asked: Mutex::default(),
    });
    level.set_hooks(Arc::clone(&listener) as _);
    listener
}

fn tick(level: &mut Level) {
    level.tick_time();
    level.tick_block_entities();
}

/// The song ends, and in playlist mode the jukebox looks for the next disc.
fn next_disc(level: &mut Level) {
    let j = super::jukebox_mut(level, JUKEBOX).expect("jukebox");
    assert!(j.song.is_some());
    j.ticks_since_song_started = 10_000;
    tick(level);
}

/// The item in the slot, 0 for none.
fn held(level: &Level, pos: BlockPos, slot: usize) -> u16 {
    let slots = crate::block::container::items(level, pos);
    slots.map_or(0, |s| if s[slot].is_empty() { 0 } else { s[slot].item })
}

fn position(level: &Level) -> Option<i32> {
    jukebox(level, JUKEBOX).and_then(|j| j.playlist_position)
}

fn plays(level: &Level) -> bool {
    jukebox(level, JUKEBOX).is_some_and(|j| j.song.is_some())
}

/// How many of `item` there are in the containers and on the ground.
fn total(level: &Level, item: ItemId) -> i32 {
    let mut n = 0;
    for pos in [JUKEBOX, CHEST, ELSEWHERE, HOPPER] {
        let slots = crate::block::container::items(level, pos).unwrap_or_default();
        n += slots
            .iter()
            .filter(|s| s.item == item.0)
            .map(|s| s.count)
            .sum::<i32>();
    }
    for id in level.entities.store.ids() {
        if let Some(data) = level.entities.item(id)
            && data.stack.item == item.0
        {
            n += data.stack.count;
        }
    }
    n
}

fn asked(listener: &Listener) -> Vec<Asked> {
    std::mem::take(&mut *listener.asked.lock().expect("asked"))
}

fn cancel(_: &mut Level, event: &mut Event) {
    event.cancelled = true;
}

#[test]
fn either_refusal_stops_the_whole_swap() {
    let (inside, above) = (INSIDE.0, ABOVE.0);
    // The disc from the chest first, pulled; then the jukebox's own, pushed.
    let into = |now| (now, above, 1, (-57.5, -58.5), 0);
    let out = |now| (now, inside, 1, (-58.5, -57.5), 1);
    for (at, handler) in [(0, cancel as Handler), (1, cancel), (0, |_, _| {})] {
        let refused = handler as usize == cancel as Handler as usize;
        let mut level = playlist(disc(INSIDE));
        let listener = listen(&mut level, at, handler, false);
        next_disc(&mut level);
        let now = level.game_time();
        let events = if refused && at == 0 {
            vec![into(now)]
        } else {
            vec![into(now), out(now)]
        };
        assert_eq!(asked(&listener), events);
        let places = (held(&level, JUKEBOX, 0), held(&level, CHEST, SLOT));
        if refused {
            // As without another disc: its own plays again.
            assert_eq!(places, (inside, above));
            assert_eq!(position(&level), None);
        } else {
            assert_eq!(places, (above, inside));
            assert_eq!(position(&level), Some(3));
        }
        assert!(plays(&level));
        assert_eq!((total(&level, INSIDE), total(&level, ABOVE)), (1, 1));
    }
}

#[test]
fn a_changed_stack_has_no_effect() {
    // Another stack or none, without and with `takes_own`.
    let handlers: [Handler; 4] = [
        |_, event| event.item_out = Some(vec![ItemStack::new(items::STONE.0, 5)]),
        |_, event| {
            event.item_out = Some(vec![ItemStack::new(items::STONE.0, 5)]);
            event.flags = 1;
        },
        |_, event| {
            event.item_out = Some(Vec::new());
            event.flags = 1;
        },
        |_, event| {
            event.item_out = Some(vec![ItemStack::new(items::STONE.0, 5)]);
            event.flags = 1;
            event.cancelled = true;
        },
    ];
    for (i, handler) in handlers.into_iter().enumerate() {
        for at in [0, 1] {
            let mut level = playlist(disc(INSIDE));
            listen(&mut level, at, handler, false);
            next_disc(&mut level);
            let swapped = held(&level, JUKEBOX, 0) == ABOVE.0;
            assert_eq!(swapped, i != 3, "handler {i} in event {at}");
            let discs = (total(&level, INSIDE), total(&level, ABOVE));
            assert_eq!(discs, (1, 1), "handler {i} in event {at}");
            assert_eq!(total(&level, items::STONE), 0, "handler {i} in event {at}");
        }
    }
}

/// A handler that takes the disc, or breaks what holds it, leaves nothing twice and loses nothing.
#[test]
fn what_a_handler_takes_or_breaks_is_there_once() {
    let handlers: [(&str, Handler); 6] = [
        ("empties the slot", |level, _| {
            put(level, CHEST, SLOT, ItemStack::EMPTY);
            put(level, ELSEWHERE, 0, disc(ABOVE));
            level.note_plugin_write();
        }),
        ("empties the slot and cancels", |level, event| {
            put(level, CHEST, SLOT, ItemStack::EMPTY);
            put(level, ELSEWHERE, 0, disc(ABOVE));
            level.note_plugin_write();
            event.cancelled = true;
        }),
        ("takes the disc out of the jukebox", |level, _| {
            set_the_item(level, JUKEBOX, ItemStack::EMPTY);
            put(level, ELSEWHERE, 0, disc(INSIDE));
            level.note_plugin_write();
        }),
        ("takes it out and cancels", |level, event| {
            set_the_item(level, JUKEBOX, ItemStack::EMPTY);
            put(level, ELSEWHERE, 0, disc(INSIDE));
            level.note_plugin_write();
            event.cancelled = true;
        }),
        ("breaks the chest", |level, _| {
            level.destroy_block(CHEST, false, None);
            level.note_plugin_write();
        }),
        ("breaks the jukebox", |level, _| {
            level.destroy_block(JUKEBOX, false, None);
            level.note_plugin_write();
        }),
    ];
    for (name, handler) in handlers {
        for at in [0, 1] {
            let mut level = playlist(disc(INSIDE));
            let listener = listen(&mut level, at, handler, false);
            next_disc(&mut level);
            assert_eq!(asked(&listener).len(), at + 1, "{name} in event {at}");
            // Nothing moved in this attempt.
            assert_ne!(held(&level, JUKEBOX, 0), ABOVE.0, "{name} in event {at}");
            assert_ne!(held(&level, CHEST, SLOT), INSIDE.0, "{name} in event {at}");
            let discs = (total(&level, INSIDE), total(&level, ABOVE));
            assert_eq!(discs, (1, 1), "{name} in event {at}");
        }
    }
}

#[test]
fn a_write_elsewhere_does_not_stop_the_swap_but_one_that_waits_does() {
    let write: Handler = |level, _| {
        place(level, BlockPos::new(1, -59, 1), ids::STONE);
        level.note_plugin_write();
    };
    for waits in [false, true] {
        let mut level = playlist(disc(INSIDE));
        listen(&mut level, 0, write, waits);
        next_disc(&mut level);
        let swapped = (ABOVE.0, INSIDE.0);
        let places = (held(&level, JUKEBOX, 0), held(&level, CHEST, SLOT));
        assert_eq!(places == swapped, !waits);
        assert_eq!((total(&level, INSIDE), total(&level, ABOVE)), (1, 1));
    }
}

/// So does one whose disc has no song the server knows: it never plays, so it looks for the next
/// one in every tick as well.
#[test]
fn an_empty_jukebox_asks_once_in_eight_ticks() {
    for inside in [ItemStack::EMPTY, ItemStack::new(INSIDE.0, 1)] {
        let mut level = playlist(inside.clone());
        let listener = listen(&mut level, 0, cancel, false);
        let start = level.game_time() + 1;
        let mut asked_in = Vec::new();
        for _ in 0..20 {
            tick(&mut level);
            asked_in.extend(asked(&listener).iter().map(|a| a.0 - start));
        }
        assert_eq!(asked_in, [0, 8, 16]);
        let own = if inside.is_empty() { 0 } else { INSIDE.0 };
        assert_eq!(held(&level, JUKEBOX, 0), own);
        assert_eq!(held(&level, CHEST, SLOT), ABOVE.0);
        assert_eq!(position(&level), None);

        // Without a listener they swap at once.
        level.hooks = None;
        tick(&mut level);
        assert_eq!(held(&level, JUKEBOX, 0), ABOVE.0);
        assert_eq!(held(&level, CHEST, SLOT), own);
        assert_eq!(position(&level), Some(3));
    }
}

/// A hopper over and one below a jukebox stay the side that acts, one event per disc.
#[test]
fn hoppers_at_a_jukebox_ask_as_before() {
    let mut level = flat_level();
    level.set_game_data(Some(crate::menu::tests::install_data()));
    place(&mut level, JUKEBOX, ids::JUKEBOX);
    place(&mut level, CHEST, ids::HOPPER);
    put(&mut level, CHEST, 0, disc(ABOVE));
    let listener = listen(&mut level, 0, |_, _| {}, false);
    tick(&mut level);
    let now = level.game_time();
    assert_eq!(asked(&listener), [(now, ABOVE.0, 1, (-57.5, -58.5), 1)]);
    assert_eq!(held(&level, JUKEBOX, 0), ABOVE.0);

    // The signal of the song keeps the hopper below from pulling until it ends.
    place(&mut level, HOPPER, ids::HOPPER);
    tick(&mut level);
    assert_eq!(asked(&listener), []);
    next_disc(&mut level);
    tick(&mut level);
    let asked: Vec<_> = asked(&listener)
        .iter()
        .map(|a| (a.1, a.2, a.3, a.4))
        .collect();
    assert_eq!(asked, [(ABOVE.0, 1, (-58.5, -59.5), 0)]);
    assert_eq!(held(&level, HOPPER, 0), ABOVE.0);
    assert_eq!((held(&level, JUKEBOX, 0), total(&level, ABOVE)), (0, 1));
}

/// Under a barrel or half of a double chest the jukebox is in no playlist: nothing moves, though
/// the disc is still in its slot. A refused one whose chest is gone does not loop its own disc.
#[test]
fn a_handler_that_ends_the_playlist_stops_the_swap() {
    let double: Handler = |level, _| {
        use soulshale_data::block::property::CHEST_TYPE;
        use soulshale_data::block::values::ChestType;
        let half = level.block(CHEST).set(CHEST_TYPE, ChestType::Left);
        level.set_block(CHEST, half, update::CLIENTS);
        level.note_plugin_write();
    };
    let barrel: Handler = |level, _| {
        put(level, CHEST, SLOT, ItemStack::EMPTY);
        place(level, CHEST, ids::BARREL);
        put(level, CHEST, SLOT, disc(ABOVE));
        level.note_plugin_write();
    };
    for (name, handler) in [("double", double), ("barrel", barrel)] {
        for at in [0, 1] {
            let mut level = playlist(disc(INSIDE));
            let listener = listen(&mut level, at, handler, false);
            next_disc(&mut level);
            assert_eq!(asked(&listener).len(), at + 1, "{name} in event {at}");
            let places = (held(&level, JUKEBOX, 0), held(&level, CHEST, SLOT));
            assert_eq!(places, (INSIDE.0, ABOVE.0), "{name} in event {at}");
            assert_eq!((total(&level, INSIDE), total(&level, ABOVE)), (1, 1));
        }
    }

    let mut level = playlist(disc(INSIDE));
    let breaks: Handler = |level, event| {
        level.destroy_block(CHEST, false, None);
        level.note_plugin_write();
        event.cancelled = true;
    };
    listen(&mut level, 0, breaks, false);
    next_disc(&mut level);
    assert!(!plays(&level));
    assert_eq!((total(&level, INSIDE), total(&level, ABOVE)), (1, 1));
}

/// A handler that starts and stops the jukebox makes it swap inside its own event: the swap
/// around it then finds other discs and moves nothing.
#[test]
fn a_swap_inside_the_event_of_another_moves_each_disc_once() {
    let restart: Handler = |level, _| {
        level.note_plugin_write();
        super::start_playing(level, JUKEBOX);
        super::stop_playing(level, JUKEBOX);
    };
    let mut level = playlist(disc(INSIDE));
    // Only in the first event, not in those of the inner swap.
    let listener = listen(&mut level, 0, |_, _| {}, false);
    let once = Arc::new(Once {
        listener,
        handler: restart,
    });
    level.set_hooks(Arc::clone(&once) as _);
    next_disc(&mut level);
    assert_eq!(asked(&once.listener).len(), 3);
    let places = (held(&level, JUKEBOX, 0), held(&level, CHEST, SLOT));
    assert_eq!(places, (ABOVE.0, INSIDE.0));
    assert_eq!((total(&level, INSIDE), total(&level, ABOVE)), (1, 1));
}

/// Runs the handler in the very first event only.
struct Once {
    listener: Arc<Listener>,
    handler: Handler,
}

impl GameHooks for Once {
    fn wants(&self, kind: EventKind) -> bool {
        self.listener.wants(kind)
    }

    fn event_level(&self, lent: &mut LentLevel<'_>, event: &mut Event) {
        let first = self.listener.asked.lock().expect("asked").is_empty();
        self.listener.event_level(lent, event);
        if first {
            (self.handler)(lent.level, event);
        }
    }
}

/// Counts the physics events that lend the level read-only and writable.
#[derive(Default)]
struct Physics(Mutex<(usize, usize)>);

impl GameHooks for Physics {
    fn wants(&self, kind: EventKind) -> bool {
        kind == EventKind::BlockPhysics
    }

    fn event(&self, _: crate::hooks::HookWorld<'_>, _: &mut Event) {
        self.0.lock().expect("count").0 += 1;
    }

    fn event_level(&self, _: &mut LentLevel<'_>, _: &mut Event) {
        self.0.lock().expect("count").1 += 1;
    }
}

/// While a disc is in both places the events of the updates only read; afterwards they write
/// again.
#[test]
fn updates_of_the_swap_lend_the_level_read_only() {
    let mut level = playlist(ItemStack::EMPTY);
    let physics = Arc::new(Physics::default());
    level.set_hooks(Arc::clone(&physics) as _);
    tick(&mut level);
    assert_eq!(held(&level, JUKEBOX, 0), ABOVE.0);
    let (read_only, writable) = *physics.0.lock().expect("count");
    assert!(read_only > 0);
    assert_eq!(writable, 0);
    assert!(!level.moves_items());
    place(&mut level, BlockPos::new(1, -59, 1), ids::STONE);
    assert!(physics.0.lock().expect("count").1 > 0);
}

/// A hopper that fills the chest between the swaps keeps every disc once.
#[test]
fn a_hopper_into_the_chest_keeps_every_disc_once() {
    let mut level = playlist(disc(INSIDE));
    let feeder = CHEST.offset(0, 1, 0);
    place(&mut level, feeder, ids::HOPPER);
    put(&mut level, feeder, 0, disc(INSIDE));
    listen(&mut level, 0, |_, _| {}, false);
    for _ in 0..4 {
        next_disc(&mut level);
        for _ in 0..10 {
            tick(&mut level);
        }
        assert_eq!(held(&level, feeder, 0), 0);
        assert_eq!((total(&level, INSIDE), total(&level, ABOVE)), (2, 1));
    }
}
