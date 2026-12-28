//! What shelves, suspicious blocks, vaults and trial spawners show inside, as Bedrock block
//! actor data. A Java client gets more than it draws (the item of a suspicious block before it
//! comes out, the mob of a trial spawner at rest); that stays out.

use soulshale_data::block::BlockState;
use soulshale_item::item_nbt::stack_from_nbt;
use soulshale_nbt::{Compound as JCompound, Tag};

use crate::items::Enchantments;
use crate::nbt::Compound;
use crate::version::Version;

/// The places of a shelf.
const SHELF_SLOTS: usize = 3;
/// `VaultSharedData.connectedParticlesRange` without a value.
const PARTICLES_RANGE: f32 = 4.5;

/// A Java item in a block entity as a Bedrock block actor's item.
fn item(nbt: Option<&JCompound>, v: &Version, enchantments: &Enchantments) -> Option<Compound> {
    v.palette
        .items()
        .framed(&stack_from_nbt(nbt?), enchantments)
}

/// An empty place in a list of items.
fn no_item() -> Compound {
    let mut c = Compound::default();
    c.string("Name", "").byte("Count", 0).short("Damage", 0);
    c
}

/// A shelf: Bedrock takes the place of an item from its index in the list.
pub(super) fn shelf(
    c: &mut Compound,
    nbt: Option<&JCompound>,
    v: &Version,
    enchantments: &Enchantments,
) {
    let mut items: [Compound; SHELF_SLOTS] = std::array::from_fn(|_| no_item());
    if let Some(Tag::List(list)) = nbt.and_then(|n| n.get("Items")) {
        for stack in list.0.iter().filter_map(Tag::as_compound).take(SHELF_SLOTS) {
            let slot = stack.get("Slot").and_then(Tag::as_i64).unwrap_or(0);
            let place = usize::try_from(slot).ok().and_then(|s| items.get_mut(s));
            if let (Some(place), Some(item)) = (place, item(Some(stack), v, enchantments)) {
                *place = item;
            }
        }
    }
    c.string("id", "Shelf").compounds("Items", &items);
}

/// Suspicious sand or gravel: the item only while it sticks out (`BrushableBlockRenderer`).
pub(super) fn brushable(
    c: &mut Compound,
    state: BlockState,
    nbt: Option<&JCompound>,
    v: &Version,
    enchantments: &Enchantments,
) {
    c.string("id", "BrushableBlock")
        .string("type", state.block().name());
    let dusted = state
        .value_by_name("dusted")
        .and_then(|d| d.parse::<i32>().ok())
        .filter(|&d| d > 0);
    let side = nbt
        .and_then(|n| n.get("hit_direction"))
        .and_then(Tag::as_i64)
        .and_then(|d| u8::try_from(d).ok())
        .filter(|&d| d < 6);
    let nbt = nbt.and_then(|n| n.get("item")).and_then(Tag::as_compound);
    if let (Some(dusted), Some(side), Some(item)) = (dusted, side, item(nbt, v, enchantments)) {
        c.compound("item", &item)
            .byte("brush_direction", side)
            .int("brush_count", dusted);
    }
}

/// A vault. The beams to the players near it are left out: Bedrock names them by entity id.
pub(super) fn vault(
    c: &mut Compound,
    nbt: Option<&JCompound>,
    v: &Version,
    enchantments: &Enchantments,
) {
    let shown = nbt
        .and_then(|n| n.get("shared_data"))
        .and_then(Tag::as_compound)
        .and_then(|d| d.get("display_item"))
        .and_then(Tag::as_compound);
    let item = item(shown, v, enchantments).unwrap_or_else(no_item);
    c.compound("display_item", &item)
        .no_longs("connected_players")
        .float("connected_particle_range", PARTICLES_RANGE);
}

/// A trial spawner: the mob only in the states that turn it (`TrialSpawnerState.hasSpinningMob`).
pub(super) fn trial_spawner(
    c: &mut Compound,
    state: BlockState,
    nbt: Option<&JCompound>,
    v: &Version,
) {
    c.string("id", "TrialSpawner");
    if !matches!(
        state.value_by_name("trial_spawner_state"),
        Some("waiting_for_players" | "active")
    ) {
        return;
    }
    if let Some(mob) = nbt.and_then(|n| super::spawned(n, "spawn_data", v)) {
        let mut data = Compound::default();
        data.string("TypeId", &mob).int("Weight", 1);
        c.compound("spawn_data", &data);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests build input by hand")]
mod tests {
    use super::*;
    use crate::blockentity::{needs_nbt, translate};

    /// The block actor of a block with these properties and this Java data.
    fn actor(block: &str, properties: &[(&str, &str)], nbt: &JCompound) -> Vec<u8> {
        let block = soulshale_data::block::BlockId::by_name(block).unwrap();
        let state = properties.iter().fold(block.default_state(), |s, (k, v)| {
            s.with_by_name(k, v).unwrap()
        });
        let state = u32::from(state.0);
        assert!(needs_nbt(state));
        let enchantments = Enchantments::default();
        translate(
            [1, 2, 3],
            state,
            Some(nbt),
            Version::latest(),
            &enchantments,
        )
        .unwrap()
    }

    fn stack(id: &str) -> JCompound {
        JCompound::default().with("id", id).with("count", 1)
    }

    fn at(actor: &[u8], text: &str) -> Option<usize> {
        actor.windows(text.len()).position(|w| w == text.as_bytes())
    }

    /// The encoded tag `write` adds.
    fn has(actor: &[u8], write: impl FnOnce(&mut Compound)) -> bool {
        let mut c = Compound::default();
        write(&mut c);
        let root = c.root();
        let tag = root.get(2..root.len().saturating_sub(1)).unwrap();
        actor.windows(tag.len()).any(|w| w == tag)
    }

    #[test]
    fn a_shelf_keeps_its_empty_places() {
        let last = stack("minecraft:diamond").with("Slot", Tag::Byte(2));
        let items = Tag::List(soulshale_nbt::List(vec![Tag::Compound(last)]));
        let nbt = JCompound::default().with("Items", items);
        let mut diamond = Compound::default();
        diamond
            .string("Name", "minecraft:diamond")
            .byte("Count", 1)
            .short("Damage", 0);
        let shelf = actor("minecraft:oak_shelf", &[], &nbt);
        assert!(has(&shelf, |c| {
            c.string("id", "Shelf")
                .compounds("Items", &[no_item(), no_item(), diamond]);
        }));
    }

    #[test]
    fn a_suspicious_block_hides_its_item_until_it_comes_out() {
        let sand = "minecraft:suspicious_sand";
        let hidden = JCompound::default().with("item", stack("minecraft:emerald"));
        let hit = hidden.clone().with("hit_direction", Tag::Byte(4));
        assert_eq!(
            at(&actor(sand, &[("dusted", "2")], &hidden), "emerald"),
            None
        );
        assert_eq!(at(&actor(sand, &[("dusted", "0")], &hit), "emerald"), None);
        let brushed = actor(sand, &[("dusted", "2")], &hit);
        assert!(at(&brushed, "minecraft:emerald").is_some());
        assert!(has(&brushed, |c| {
            c.byte("brush_direction", 4).int("brush_count", 2);
        }));
    }

    #[test]
    fn a_vault_shows_its_item() {
        let shared = JCompound::default().with("display_item", stack("minecraft:heavy_core"));
        let nbt = JCompound::default().with("shared_data", shared);
        for ominous in ["false", "true"] {
            let vault = actor("minecraft:vault", &[("ominous", ominous)], &nbt);
            assert!(at(&vault, "display_item") < at(&vault, "minecraft:heavy_core"));
        }
        let empty = JCompound::default().with("shared_data", JCompound::default());
        let empty = actor("minecraft:vault", &[], &empty);
        assert!(has(&empty, |c| {
            c.compound("display_item", &no_item());
        }));
    }

    #[test]
    fn a_trial_spawner_shows_its_mob_while_it_turns() {
        let entity = JCompound::default().with("id", "minecraft:breeze");
        let data = JCompound::default().with("entity", entity);
        let nbt = JCompound::default().with("spawn_data", data);
        let of = |state| {
            let state = [("trial_spawner_state", state)];
            actor("minecraft:trial_spawner", &state, &nbt)
        };
        for state in ["waiting_for_players", "active"] {
            assert!(has(&of(state), |c| {
                c.string("TypeId", "minecraft:breeze");
            }));
        }
        assert_eq!(at(&of("cooldown"), "breeze"), None);
    }
}
