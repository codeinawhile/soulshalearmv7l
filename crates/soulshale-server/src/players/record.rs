//! A player's live state as its saved data takes it over.

use soulshale_game::entities::PERSISTENT_DATA;
use soulshale_game::inventory::PlayerInventory;
use soulshale_game::item::ItemStack;
use soulshale_game::level::Level;
use soulshale_nbt::{List, Tag};
use soulshale_storage::player_data::{MenuReturn, PlayerData as SavedPlayer, PlayerDataStore};
use soulshale_world::entity::{EntityFlags, EntityId};

use super::LIVE_KEYS;
use super::game_mode::game_mode_id;
use super::pearls::PEARLS_TAG;
use crate::global::Global;

/// Returns a saved stack to `player` of the world `dimension`, with its receipt
/// ([`soulshale_plugin_bridge::PluginPorts::restore_saved`]). Keeps the inventory private until the writer confirms the snapshot and receipt.
pub(crate) fn restore_saved(
    (store, dimension): (&PlayerDataStore, &str),
    level: &mut Level,
    global: &Global,
    player: u128,
    stack: ItemStack,
    receipt: u128,
) -> std::io::Result<bool> {
    let id = level
        .entities
        .player_by_uuid(player)
        .ok_or_else(|| std::io::Error::other("missing player"))?;
    let live = level
        .entities
        .player(id)
        .ok_or_else(|| std::io::Error::other("missing inventory"))?;
    // A dead player respawns without what it gets now: it has no room.
    let dead = live.survival.is_dead_or_dying();
    let mut inventory = live.inventory.clone();
    let mut before = soulshale_nbt::Compound::new();
    inventory.save(&mut before);
    soulshale_game::menu::save_menu_items(&inventory, &mut before);
    if let Some(vehicle) = level.save_root_vehicle(id) {
        before.insert("RootVehicle", Tag::Compound(vehicle));
    }
    let fits = !dead && inventory.restore_deposit(stack);
    let change = if fits {
        Some(
            data_change(dimension, level, Some(global), id, Some(&inventory))
                .ok_or_else(|| std::io::Error::other("missing player snapshot"))?
                .1,
        )
    } else {
        None
    };
    match store.return_to_live(player, receipt, change, before)? {
        MenuReturn::AlreadyCommitted => Ok(true),
        MenuReturn::NoRoom => Ok(false),
        MenuReturn::Committed => {
            let entities = &mut level.entities;
            let live = entities
                .player_mut(id)
                .ok_or_else(|| std::io::Error::other("missing inventory"))?;
            live.inventory.items = inventory.items;
            live.inventory.offhand = inventory.offhand;
            soulshale_game::player::send_inventory(entities, id);
            Ok(true)
        }
    }
}

/// The change of the saved data that takes over the live state of the player `id`, with
/// `inventory` in place of its own.
pub(super) fn data_change(
    dimension: &str,
    level: &Level,
    global: Option<&Global>,
    id: EntityId,
    inventory: Option<&PlayerInventory>,
) -> Option<(u128, impl FnOnce(&mut SavedPlayer) + Clone + Send + use<>)> {
    let entities = &level.entities;
    let entity = entities.store.get(id)?;
    let player = entities.player(id)?;
    let pos = entity.pos();
    let pos = [pos.x, pos.y, pos.z];
    let rotation = [entity.rot().y_rot, entity.rot().x_rot];
    let flags = entity.flags();
    let on_ground = flags.contains(EntityFlags::ON_GROUND);
    let dimension = dimension.to_owned();
    let game_mode = game_mode_id(player.game_mode);
    let uuid = entity.uuid();
    let mut live = soulshale_nbt::Compound::new();
    live.insert("UUID", Tag::uuid(uuid));
    let motion = entity.velocity();
    live.insert(
        "Motion",
        Tag::List(List(vec![
            Tag::Double(motion.x),
            Tag::Double(motion.y),
            Tag::Double(motion.z),
        ])),
    );
    if let Some(tags) = entities.tags_nbt(id) {
        live.insert("Tags", tags);
    }
    if let Some(data) = entities.persistent_data(id) {
        live.insert(PERSISTENT_DATA, data.clone());
    }
    let inventory = inventory.unwrap_or(&player.inventory);
    inventory.save(&mut live);
    soulshale_game::menu::save_menu_items(inventory, &mut live);
    player.survival.save(&mut live);
    live.insert(
        "post_effects",
        Tag::List(List(
            player
                .post_effects
                .iter()
                .map(|e| Tag::String(e.clone()))
                .collect(),
        )),
    );
    live.insert("recipeBook", player.recipe_book.save());
    if let Some(previous) = player.previous_game_mode {
        live.insert("previousPlayerGameType", Tag::Int(game_mode_id(previous)));
    }
    // Players do not glide, freeze or keep explosion impulses here yet: those keys carry
    // the state of a player that does none of it.
    live.insert(
        "FallFlying",
        Tag::Byte(i8::from(flags.contains(EntityFlags::FALL_FLYING))),
    );
    live.insert("current_impulse_context_reset_grace_time", Tag::Int(0));
    live.insert("spawn_extra_particles_on_fall", Tag::Byte(0));
    if let Some((attacker, tick)) = player.survival.last_hurt_by_mob
        && let Some(uuid) = soulshale_game::mob::last_hurt_by_mob_uuid(player, entities, attacker)
    {
        live.insert("last_hurt_by_mob", Tag::uuid(uuid));
        live.insert(
            "ticks_since_last_hurt_by_mob",
            Tag::Int(player.survival.tick_count.wrapping_sub(tick)),
        );
    }
    if let Some(vehicle) = level.save_root_vehicle(id) {
        live.insert("RootVehicle", Tag::Compound(vehicle));
    }
    let icon = global.map(|global| {
        global
            .systems
            .game
            .waypoints()
            .get(&uuid)
            .and_then(crate::command_state::WaypointIcon::to_nbt)
    });
    if let Some(Some(icon)) = &icon {
        live.insert("locator_bar_icon", Tag::Compound(icon.clone()));
    }
    let (abilities, flying) = (player.survival.abilities, player.survival.flying);
    let icon_is_live = icon.is_some();
    let change = move |data: &mut SavedPlayer| {
        data.pos = pos;
        data.rotation = rotation;
        data.on_ground = on_ground;
        data.dimension = dimension;
        data.game_mode = game_mode;
        for key in LIVE_KEYS {
            data.other.remove(key);
        }
        if icon_is_live {
            data.other.remove("locator_bar_icon");
        }
        let saved = match data.other.remove("abilities") {
            Some(Tag::Compound(c)) => c,
            _ => soulshale_nbt::Compound::new(),
        };
        data.other
            .insert("abilities", Tag::Compound(abilities.save(flying, saved)));
        // `LivingEntity` writes the brain (a player's has no memories): a new player's file
        // has it from its first save, a loaded file keeps its own.
        if data.other.get("Brain").is_none() {
            let mut brain = soulshale_nbt::Compound::new();
            brain.insert("memories", soulshale_nbt::Compound::new());
            data.other.insert("Brain", Tag::Compound(brain));
        }
        // The pearls live in their worlds while the player is online.
        data.other.remove(PEARLS_TAG);
        for (key, tag) in live.iter() {
            data.other.insert(key, tag.clone());
        }
    };
    Some((uuid, change))
}
