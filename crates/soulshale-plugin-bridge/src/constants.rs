//! What plugins read before the server runs, in their `load`
//! ([`soulshale_plugin_host::Settings::constants`]): the version, the uptime, the memory and CPU
//! use, the rules of `soulshale.toml`, Minecraft's English texts, and the static facts of blocks
//! (`blocks.rs`), items, entity types and attributes (`data.rs`). Nothing here needs a world, a
//! player or the data packs.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use soulshale_abi::server::{ServerResources, ServerVersion};
use soulshale_abi::translations::translation_limits;
use soulshale_abi::{Str, WorldHandle, status};
use soulshale_config::{Config, RuleSet as _};
use soulshale_game::effect::limits::AttributeLimits;
use soulshale_platform::time::{Instant, now};
use soulshale_plugin_host::Text;
use soulshale_plugin_host::api::{self, Caller, Error, Result, ServerGlobal, TranslationsGlobal};
use soulshale_protocol::text::Language;

/// Vanilla's English language table, the server's only one: loaded beside the plugins, so one
/// that asks for a text in its `load` waits for it.
#[derive(Clone, Debug, Default)]
pub struct English(Arc<OnceLock<Arc<Language>>>);

impl English {
    /// Runs `load`, which prepares what the table comes from, and publishes the table it
    /// returns; an empty one when it panics, so nobody waits for ever.
    pub fn load_with<T>(&self, load: impl FnOnce() -> (T, Language)) -> T {
        struct Empty<'a>(&'a English);
        impl Drop for Empty<'_> {
            fn drop(&mut self) {
                self.0.0.get_or_init(Arc::default);
            }
        }
        let _otherwise = Empty(self);
        let (prepared, language) = load();
        self.0.get_or_init(|| Arc::new(language));
        prepared
    }

    /// The table, once it is loaded.
    pub fn wait(&self) -> &Arc<Language> {
        self.0.wait()
    }
}

/// The answers that need no running server.
#[derive(Debug)]
pub struct Constants {
    /// `soulshale.toml` rules as TOML text, by key (server rules and the overworld's).
    pub(crate) rules: HashMap<String, String>,
    /// The memory and CPU use of the process, read once a plugin asks.
    resources: crate::resources::ResourceUse,
    /// When the server's start began.
    started: Instant,
    /// The highest values of the attributes: the server's table, which plugins may change.
    pub(crate) attribute_limits: AttributeLimits,
    english: English,
}

impl Constants {
    /// The answers of a server with this configuration whose start began at `started`.
    pub fn new(
        config: &Config,
        started: Instant,
        attribute_limits: AttributeLimits,
        english: English,
    ) -> Self {
        let mut rules = HashMap::new();
        let server = &config.server;
        for info in soulshale_config::ServerRules::RULES {
            if let Some(v) = server.get(info.key) {
                rules.insert(info.key.to_owned(), v.to_string());
            }
        }
        let world = config.world_rules(soulshale_server_state::VANILLA_DIMENSIONS[0]);
        for info in soulshale_config::WorldRules::RULES {
            if let Some(v) = world.get(info.key) {
                rules.insert(info.key.to_owned(), v.to_string());
            }
        }
        Self {
            rules,
            resources: crate::resources::ResourceUse::default(),
            started,
            attribute_limits,
            english,
        }
    }
}

impl ServerGlobal for Constants {
    fn version(&self, _caller: &Caller<'_>, out: &mut dyn FnMut(&ServerVersion)) -> Result<()> {
        out(&ServerVersion {
            size: soulshale_abi::size_of::<ServerVersion>(),
            protocol: soulshale_data::version::PROTOCOL_VERSION,
            game: Str::new(soulshale_data::version::VERSION_ID),
            software: Str::new("Soulshale"),
            software_version: Str::new(env!("CARGO_PKG_VERSION")),
        });
        Ok(())
    }

    fn resources(&self, _caller: &Caller<'_>) -> Result<ServerResources> {
        Ok(self.resources.latest().record())
    }

    fn uptime(&self, _caller: &Caller<'_>) -> Result<u64> {
        let up = now().saturating_duration_since(self.started);
        Ok(u64::try_from(up.as_millis()).unwrap_or(u64::MAX))
    }
}

impl TranslationsGlobal for Constants {
    fn vanilla(&self, _caller: &Caller<'_>, key: &str) -> Result<String> {
        let text = self.english.wait().get(key).map(str::to_owned);
        text.ok_or_else(|| Error::not_found("Minecraft has no text of the key"))
    }
}

/// While the server runs; [`Constants`] answers `vanilla`.
impl TranslationsGlobal for crate::Services {
    fn plain(&self, _caller: &Caller<'_>, text: Text<'_>) -> Result<String> {
        let (Text::Plain(raw) | Text::Json(raw)) = text;
        if raw.len() > translation_limits::MAX_TEXT as usize {
            return Err(Error::new(status::LIMIT, "the text is too long"));
        }
        Ok(self.live()?.english(&crate::component(text)))
    }
}

impl api::WorldHandles for Constants {
    fn current_handle(&self, _index: u32) -> Option<WorldHandle> {
        None
    }
}

/// The interfaces without a function that answers before the server runs.
macro_rules! need_the_server {
    ($($interface:ident)*) => { $( impl api::$interface for Constants {} )* };
}

need_the_server! {
    AdvancementsGlobal AiGlobal BackupsGlobal BedrockGlobal BossBarsGlobal ChunksGlobal ClientGlobal CommandsGlobal EntitiesGlobal HostingGlobal InventoriesGlobal ItemsGlobal MenuStorageGlobal MapsGlobal NetworkGlobal PlayersGlobal RecipesGlobal SchedulerGlobal ScoreboardGlobal StructuresGlobal TrimGlobal WorldsGlobal
}

#[cfg(test)]
#[path = "constants_tests.rs"]
mod tests;
