//! The entities `/summon` makes and the NBT they take (`EntityType.loadEntityRecursive`).

#![allow(
    clippy::cast_possible_truncation,
    reason = "Vanilla's numeric casts: `as` truncates, saturates and rounds like Java's primitive conversions"
)]

use std::sync::Arc;

use soulshale_base::{BlockPos, Vec3};
use soulshale_command::error::CommandError;
use soulshale_data::block::BlockState;
use soulshale_data::entity::{EntityTypeId, ids};
use soulshale_game::level::Level;
use soulshale_nbt::Tag;
use soulshale_world::entity::{EntityId, NewEntity};

use super::data;
use super::select;

/// `Entity.load` of the data given to `/summon` on a mob just made (with `finalizeSpawn`
/// when `finalize`): its `UUID` (`uuid`) replaces the constructor's, the given tags go on top
/// of what the mob has (like `data merge`).
pub fn load_summoned(
    seeds: &soulshale_game::seeds::Seeds,
    game_data: Option<&soulshale_gamedata::GameData>,
    entities: &mut soulshale_game::entities::Entities,
    id: soulshale_world::entity::EntityId,
    uuid: Option<u128>,
    nbt: &soulshale_nbt::Compound,
    finalize: bool,
) -> Result<(), CommandError> {
    if let Some(uuid) = uuid {
        entities.store.set_uuid(id, uuid);
    }
    let mut loaded = data::entity_nbt(game_data, entities, id).unwrap_or_default();
    // Without `Health` the mob has its full health.
    if !finalize {
        loaded.remove("Health");
    }
    // Only a given `Brain` makes a new brain (`readAdditionalSaveData`): the saved one would
    // draw the sensor delays again.
    loaded.remove("Brain");
    // Only the given `attributes` become instances (`AttributeMap.load`): the saved list
    // holds every attribute the kind writes, which would all count as given and go out
    // with the mob's pairing.
    loaded.remove("attributes");
    // `Bat.readAdditionalSaveData` reads a missing `BatFlags` as 0: a summoned bat flies
    // unless the given data says it rests, though its constructor made it rest.
    loaded.remove("BatFlags");
    // Camels always save `Tame`, which loading would turn into the synced tame flag; a
    // villager's data counts as final only when it was given.
    for key in ["Tame", "VillagerData", "VillagerDataFinalized"] {
        if !finalize {
            loaded.remove(key);
        }
    }
    loaded.merge(nbt);
    loaded.remove("Pos");
    data::apply_entity_nbt(seeds, game_data, entities, id, &loaded)?;
    if let Some(m) = entities.mob_mut(id) {
        soulshale_game::mob::loaded_cure_effects(m);
    }
    Ok(())
}

/// `/summon` of an armor stand or mannequin; `uuid` is the given one, else the entity
/// draws its own.
pub fn load_decor(
    level: &mut Level,
    kind: EntityTypeId,
    uuid: Option<u128>,
    pos: Vec3,
    nbt: &soulshale_nbt::Compound,
) -> Result<EntityId, CommandError> {
    let failed = || CommandError::new("commands.summon.failed", vec![]);
    // Armor stands and mannequins are no `Mob`: loaded without `finalizeSpawn`.
    let mut full = nbt.clone();
    full.insert("id", kind.name());
    full.insert(
        "Pos",
        soulshale_nbt::List(vec![
            Tag::Double(pos.x),
            Tag::Double(pos.y),
            Tag::Double(pos.z),
        ]),
    );
    // The constructor takes the entity's seed, then its UUID from it (`createInsecureUUID`);
    // the load replaces a given one.
    let seed = soulshale_game::seeds::new_entity_seed(&level.seeds);
    let uuid = uuid.unwrap_or_else(|| level.seeds.uuid());
    if select::find_uuid(&level.entities, uuid).is_some() {
        return Err(CommandError::new("commands.summon.failed.uuid", vec![]));
    }
    full.insert("UUID", Tag::uuid(uuid));
    let loaded = soulshale_game::mob::load_mob(&full, seed, &level.settings.attribute_limits)
        .ok_or_else(failed)?;
    let network_ids = Arc::clone(level.network_ids_arc());
    let id = soulshale_game::mob::make(
        &mut level.entities,
        &network_ids,
        loaded.uuid,
        loaded.pos,
        loaded.rot,
        loaded.data,
    );
    if let Some(mut e) = level.entities.store.get_mut(id) {
        e.set_velocity(loaded.velocity);
    }
    level.entities.set_tags(id, tags(nbt));
    soulshale_game::mob::load_base(&mut level.entities, id, &full, true);
    level.added(id);
    Ok(id)
}

/// The command tags of an entity's NBT.
pub fn tags(nbt: &soulshale_nbt::Compound) -> Vec<String> {
    match nbt.get("Tags") {
        Some(Tag::List(l)) => {
            l.0.iter()
                .filter_map(|t| t.as_str().map(str::to_owned))
                .collect()
        }
        _ => Vec::new(),
    }
}

/// `/summon` of items, falling blocks, TNT and the kinds without data.
pub fn load_plain(
    level: &mut Level,
    kind: EntityTypeId,
    uuid: u128,
    pos: Vec3,
    nbt: &soulshale_nbt::Compound,
    fresh_seed: Option<i64>,
) -> Result<EntityId, CommandError> {
    use soulshale_game::entities::{FallingBlockData, PrimedTntData, SupportingBlock};
    let level_data = level.game_data_arc().cloned();
    let seeds = level.seeds.clone();
    let duplicate = || CommandError::new("commands.summon.failed.uuid", vec![]);
    let short = |key: &str, default: i32| {
        nbt.get(key)
            .and_then(Tag::as_i64)
            .and_then(|v| i16::try_from(v).ok())
            .map_or(default, i32::from)
    };
    // `BlockState.CODEC`: a block id or `{id, properties}` (`{Name, Properties}` too).
    let block_state = |key: &str, default: BlockState| {
        nbt.get(key)
            .and_then(soulshale_game::level::read_state_codec)
            .unwrap_or(default)
    };
    // The level's allocator (the server's shared one).
    let network_id = level.network_ids_arc().next();
    let new = NewEntity::new(kind, network_id, uuid, pos);
    let entities = &mut level.entities;
    let id = if kind == ids::ITEM {
        let stack = match nbt.get("Item") {
            Some(Tag::Compound(c)) => soulshale_game::inventory::stack_from_nbt(c),
            _ => soulshale_protocol::item::ItemStack::EMPTY,
        };
        // An item entity without an item discards itself while loading, and
        // `tryAddFreshEntityWithPassengers` refuses removed entities.
        if stack.is_empty() {
            return Err(duplicate());
        }
        let short = |name: &str, default: i16| {
            nbt.get(name)
                .and_then(Tag::as_i64)
                .map_or(default, |v| v as i16)
        };
        let mut data = soulshale_game::item_entity::ItemData::new(
            stack,
            short("PickupDelay", 0),
            None,
            soulshale_game::item_entity::loaded_random(
                fresh_seed.unwrap_or_else(|| seeds.entity_seed()),
            ),
        );
        data.age = short("Age", 0);
        data.health = short("Health", 5);
        data.fire_ticks = i32::from(short("Fire", 0)).max(0);
        entities.make_item(network_id, uuid, pos, Vec3::new(0.0, 0.0, 0.0), 0.0, data)
    } else if kind == ids::FALLING_BLOCK {
        let mut data = FallingBlockData::new(
            block_state(
                "BlockState",
                soulshale_data::block::ids::SAND.default_state(),
            ),
            nbt.get_bool_or("DropItem", true),
            BlockPos::new(0, 0, 0),
            // The seed the fresh UUID's entity took: one draw of the seed stream per entity.
            fresh_seed.unwrap_or_else(|| seeds.entity_seed()),
        );
        data.time = nbt
            .get("Time")
            .and_then(Tag::as_i64)
            .and_then(|v| i32::try_from(v).ok())
            .unwrap_or(0);
        data.hurt_entities = nbt.get_bool("HurtEntities").unwrap_or_else(|| {
            soulshale_game::block::is_anvil(level_data.as_deref(), data.state.block())
        });
        if let Some(Tag::Float(v)) = nbt.get("FallHurtAmount") {
            data.fall_hurt_amount = *v;
        }
        if let Some(v) = nbt.get("FallHurtMax").and_then(Tag::as_i64) {
            data.fall_hurt_max = i32::try_from(v).unwrap_or(40);
        }
        data.cancel_drop = nbt.get_bool_or("CancelDrop", false);
        if let Some(Tag::Compound(c)) = nbt.get("TileEntityData") {
            *data.block_data = Some(Box::new(c.clone()));
        }
        entities.make_falling_block(new, data)
    } else if kind == ids::TNT {
        let power = match nbt.get("explosion_power") {
            Some(Tag::Float(v)) => v.clamp(0.0, 128.0),
            _ => 4.0,
        };
        let data = PrimedTntData {
            fuse: short("fuse", 80),
            state: block_state(
                "block_state",
                soulshale_data::block::ids::TNT.default_state(),
            ),
            owner: None,
            explosion_power: power,
            fluid_tracked: false,
            fall_distance: match nbt.get("fall_distance") {
                Some(Tag::Double(v)) => *v,
                _ => 0.0,
            },
            stuck: soulshale_base::Vec3::ZERO,
            supporting: SupportingBlock::default(),
            used_portal: false,
            tick_count: 0,
        };
        entities.make_primed_tnt(new, data)
    } else {
        entities.store.spawn(new, |_| 0)
    };
    // `snapTo(pos)` after loading: the position is the command's, the rest the NBT's.
    let mut loaded = nbt.clone();
    loaded.remove("Pos");
    data::apply_entity_nbt(&seeds, level_data.as_deref(), entities, id, &loaded)?;
    level.added(id);
    Ok(id)
}
