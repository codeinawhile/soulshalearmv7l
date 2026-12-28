//! The asynchronous `reloadResources` of `/reload` and `/datapack`: packs are opened and loaded
//! on a worker thread, and the results swapped in at the next global pre-phase. Dynamic
//! registries keep what was loaded at start, like Vanilla. An element of a reloadable registry
//! that fails to load fails the whole reload (the previous data stays) and the start
//! ([`checked_game_data`]), like Vanilla's `RegistryDataLoader`. The packs themselves are
//! command execution's ([`DataPacks`]).

use std::sync::Arc;

use soulshale_datapack::{LoadedPacks, OpenedPack};
use soulshale_gamedata::GameData;
use soulshale_gamedata::registry_errors::{self, ElementError};
use soulshale_protocol::packets::common::RegistryTags;
use soulshale_protocol::text::Component;

use crate::commands::CommandSource;
use crate::commands::functions::{self, FunctionLibrary};
use crate::global::Global;
use crate::systems::RegistryTags as TagMap;

pub(crate) use soulshale_command_exec::packs::{
    DataPacks, Selected, layers, registry_tags, select,
};

/// What a reload loaded, ready to be swapped in.
struct Reloaded {
    /// The pack directories of the structure templates.
    template_roots: Vec<std::path::PathBuf>,
    tags: Option<(Arc<TagMap>, Vec<RegistryTags>)>,
    functions: FunctionLibrary,
    /// Loot tables, predicates, item modifiers, recipes and the item and block data read
    /// from tags.
    game: Option<Arc<soulshale_gamedata::GameData>>,
    advancements: Arc<soulshale_game::advancements::Advancements>,
    advancement_roots: Vec<std::path::PathBuf>,
}

/// Loads the `opened` packs (off the tick thread): the tags of the existing registries and the
/// functions.
fn load(
    global: &Global,
    frame: &std::sync::Arc<crate::frame::Frame>,
    opened: &[OpenedPack],
) -> Result<Reloaded, String> {
    let data_packs = &global.systems.packs;
    let (tags, game) = match data_packs.loaded() {
        Some(loaded) => {
            let reloaded = loaded.reload(opened).map_err(|e| e.to_string())?;
            for warning in &reloaded.warnings {
                log::warn!("{warning}");
            }
            let game = crate::blocks::game_data_with(
                Some(&reloaded),
                data_packs.plugin_recipes.snapshot(),
            );
            (
                Some((
                    registry_tags(&reloaded),
                    soulshale_net::network_tags(&reloaded),
                )),
                Some(Arc::new(game)),
            )
        }
        None => (None, None),
    };
    // `ReloadableServerRegistries` first: the functions parse against the new advancements,
    // then (`ReloadableServerResources`) against the new loot data.
    let advancements = Arc::new(crate::commands::load_advancements(
        opened,
        &global.systems.game.plugin_advancements(),
    ));
    let mut errors = game.as_deref().map(game_errors).unwrap_or_default();
    errors.extend_from_slice(advancements.errors());
    check_registries(&errors)?;
    log::info!("Loaded {} advancements", advancements.len());
    let functions = functions::load(
        &global.parts(),
        &**frame,
        opened,
        game.clone(),
        tags.as_ref().map(|(tags, _)| Arc::clone(tags)),
        Some(Arc::clone(&advancements)),
    );
    let roots = layers(opened);
    Ok(Reloaded {
        advancement_roots: roots.clone(),
        template_roots: roots,
        tags,
        functions,
        game,
        advancements,
    })
}

/// The end of `reloadResources` on the server thread: the new tags and functions
/// (`#minecraft:load` runs next tick); players and joining clients get the tags.
fn apply(
    global: &Global,
    frame: &std::sync::Arc<crate::frame::Frame>,
    reloaded: Reloaded,
    network: Option<&soulshale_net::Network>,
) {
    if let Some((tags, network_tags)) = reloaded.tags {
        let damage = tags.get(soulshale_data::names::registry::DAMAGE_TYPE);
        global
            .world
            .level
            .damage_types
            .set_tags(|name| damage?.get(name).map(Vec::as_slice));
        global.systems.game.set_tags(tags);
        // `PlayerList.reloadResources`.
        global.roster.players.broadcast(
            &soulshale_protocol::packets::play::clientbound::UpdateTags {
                registries: network_tags.clone(),
            },
            None,
        );
        if let Some(network) = network {
            network.set_tags(
                &soulshale_protocol::packets::configuration::clientbound::UpdateTags {
                    registries: network_tags,
                },
            );
        }
    }
    global.systems.game.set_functions(reloaded.functions);
    // `StructureTemplateManager.onResourceManagerReload`.
    global.world.templates.reload(reloaded.template_roots);
    if let Some(game) = reloaded.game {
        // `PlayerList.reloadResources`: the recipes go to every player.
        let packet = soulshale_protocol::SharedPacket::of(&game.recipes.update_packet());
        global.world.set_game(game);
        *global
            .world
            .recipes_packet
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::clone(&packet);
        global.roster.players.broadcast_shared(&packet, None);
        crate::plugin_recipes::send_recipe_books(global, frame);
    }
    // `ServerAdvancementManager` reload; `PlayerAdvancements.reload` per online player.
    global
        .systems
        .game
        .set_advancements(reloaded.advancements, reloaded.advancement_roots);
    crate::progress::reload_advancements(global, frame);
    global.systems.packs.mark_applied();
}

/// `ReloadCommand.reloadPacks` (`MinecraftServer.reloadResources`): selects `ids` at once (so
/// the next commands see the selection, as after Vanilla's blocking reload), loads them on a
/// worker thread and swaps the results in at the next global pre-phase. A failure restores
/// the selection and `level.dat`'s `DataPacks` of the packs that were loaded last (so the
/// failed packs are not disabled and the next `/reload` tries them again), unless another
/// reload followed, and is reported to `source` with `commands.reload.failure`. After the swap
/// plugins get `RESOURCES_RELOADED` with `cause` (`soulshale_abi::events::reload_cause`).
pub(crate) fn reload(
    global: &Global,
    frame: &std::sync::Arc<crate::frame::Frame>,
    ids: &[String],
    source: &CommandSource,
    cause: u32,
) {
    let Some(global) = global.arc() else {
        return;
    };
    let packs = global.systems.packs.repository().packs(ids);
    let reload = global.systems.packs.begin(&global.world, ids);
    let failed_reload = reload.clone();
    let failed = move |global: &Global, source: &CommandSource, e: &dyn std::fmt::Display| {
        log::warn!("Failed to execute reload: {e}");
        global.systems.packs.failed(&global.world, &failed_reload);
        source.send_failure(
            &global.parts(),
            Component::translatable("commands.reload.failure", vec![]),
        );
    };
    let worker = Arc::clone(&global);
    let frame = Arc::clone(frame);
    let worker_source = source.clone();
    let worker_failed = failed.clone();
    let work = move || {
        let global = worker;
        let data_packs = &global.systems.packs;
        let _serial = data_packs.serial();
        // What the reload applied before this one replaced.
        data_packs.remove_outdated(&[]);
        let opened = data_packs.open(&packs);
        match load(&global, &frame, &opened) {
            Ok(reloaded) => {
                if let Some(handle) = frame.handle.get() {
                    data_packs.loaded_by(reload, reloaded.template_roots.clone());
                    let applied = Arc::clone(&global);
                    handle.run_global(move |server| {
                        let frame = Arc::clone(server.frame());
                        apply(&applied, &frame, reloaded, server.network());
                        server.share_game_data();
                        server.release_memory_soon();
                        server.fire_global(|plugins| plugins.resources_reloaded(cause));
                    });
                }
            }
            Err(e) => {
                data_packs.remove_outdated(&layers(&opened));
                worker_failed(&global, &worker_source, &e);
            }
        }
    };
    if global.systems.packs.is_synchronous() {
        work();
        return;
    }
    if let Err(e) = global.systems.packs.spawn(work) {
        failed(&global, source, &e);
    }
}

/// The registry loading errors of the reloadable registries in `game`: loot tables,
/// predicates, item modifiers, context providers, slot sources and recipes.
fn game_errors(game: &GameData) -> Vec<ElementError> {
    let mut errors = game.loot.broken().to_vec();
    errors.extend_from_slice(&game.recipes.broken);
    errors
}

/// `RegistryDataLoader.logErrors`: logs every registry loading error, grouped by registry;
/// `Err` when there is one.
fn check_registries(errors: &[ElementError]) -> Result<(), String> {
    if errors.is_empty() {
        return Ok(());
    }
    log::error!(
        "Registry loading errors:\n{}",
        registry_errors::report(errors)
    );
    Err(format!(
        "Failed to load registries due to errors: {} broken data pack files (listed above)",
        errors.len()
    ))
}

/// The game data of the packs loaded at start ([`crate::blocks::game_data`]), with the
/// advancements of `opened` read meanwhile to check them: registry loading errors stop the
/// start, like Vanilla's `Main` (`--safeMode` loads the Vanilla data pack only).
pub(crate) fn checked_game_data(
    packs: Option<&LoadedPacks>,
    opened: &[OpenedPack],
) -> Result<GameData, crate::server::StartError> {
    let (game, advancement_errors) = std::thread::scope(|scope| {
        let advancements = scope.spawn(|| {
            crate::commands::load_advancements(opened, &std::collections::BTreeMap::new())
                .errors()
                .to_vec()
        });
        let game = crate::blocks::game_data(packs);
        let errors = advancements
            .join()
            .unwrap_or_else(|e| std::panic::resume_unwind(e));
        (game, errors)
    });
    let mut errors = if packs.is_some() {
        game_errors(&game)
    } else {
        Vec::new()
    };
    errors.extend(advancement_errors);
    check_registries(&errors).map_err(|e| {
        crate::server::StartError::Io(format!(
            "{e}. Failed to load datapacks, can't proceed with server load. You can either fix \
             your datapacks or reset to vanilla with --safeMode"
        ))
    })?;
    Ok(game)
}
