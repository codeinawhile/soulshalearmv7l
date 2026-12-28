//! The plugin's own text keys, translated by the server for each player
//! (`soulshale.translations`), as Paper renders the translations plugins register with
//! Adventure's global translator.
//!
//! Send texts with the plugin's keys (`Component::translatable("myplugin.greeting")`,
//! `<lang:myplugin.greeting:'<name>'>`); the server renders each in the language of the player
//! who gets it: chat, action bar, titles, boss bars, scoreboards, the tab list, kicks and
//! entity names. Item names and lore are not translated, as on Paper; render those with
//! [`pattern`] yourself.
//!
//! The patterns come from the package's `lang/<locale>.json` files (read before `load`) or
//! from [`register`], in Minecraft's language file format: a JSON object of keys and patterns,
//! `%s` for the next argument, `%1$s` for the first, `%%` for a percent sign. A player of
//! `de_at` gets the pattern of `de_at`, else of `de`, else of the default locale
//! ([`set_default_locale`], `en_us` unless set), else of `en_us`. English locales such as
//! `en_gb` get `en_us` before the default locale. WebAssembly plugins have no package:
//! register the files with [`register`] and `include_str!`.
//!
//! Minecraft's own texts are there in English only: [`vanilla`] gives the one of a key, [`plain`]
//! turns a whole text into words.
//!
//! ```no_run
//! use soulshale_plugin::prelude::*;
//! use soulshale_plugin::translations;
//!
//! fn setup() -> Result<()> {
//!     translations::register("en_us", r#"{"myplugin.greeting": "Hello, %s!"}"#)?;
//!     translations::register("de", r#"{"myplugin.greeting": "Hallo, %s!"}"#)?;
//!     Ok(())
//! }
//!
//! fn greet(player: Uuid, name: &str) -> Result<()> {
//!     Player::new(player).send(Component::translatable("myplugin.greeting").args([name]))
//! }
//! ```

use crate::error::Result;
use crate::raw;
use crate::text::{Text, string};

/// Adds patterns for a locale (`en_us`, `ru_ru`, or a language alone: `ru`): `json` is a JSON
/// object of keys and patterns. A key registered before for that locale gets the new pattern;
/// texts sent from then on use them. Works in `load` and later.
pub fn register(locale: &str, json: &str) -> Result<()> {
    raw::translations::add(locale, json.as_bytes())
}

/// The locale tried after the player's locale and its language (`en_us` unless set). Players of
/// `en_gb` and other English locales get the texts of `en_us` before it.
pub fn set_default_locale(locale: &str) -> Result<()> {
    raw::translations::set_default_locale(locale)
}

/// Removes the plugin's patterns, those of its package's `lang/` folder included.
pub fn clear() -> Result<()> {
    raw::translations::clear()
}

/// The pattern the server picks for `key` and a player of `locale`, over every plugin's
/// patterns; [`crate::ErrorCode::NotFound`] when no plugin has one.
pub fn pattern(key: &str, locale: &str) -> Result<String> {
    raw::translations::pattern(key, locale)
}

/// A pattern and the locale it is registered for ([`find`]).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Found {
    /// The pattern, with its placeholders.
    pub pattern: String,
    /// The locale it is from: the asked one, or the one the search fell back to.
    pub locale: String,
}

/// [`pattern`] with the locale the text is from; `None` when no plugin has one. So a plugin
/// knows whether a text is in the player's language or in the one it falls back to.
///
/// ```no_run
/// # use soulshale_plugin::{prelude::*, translations};
/// # fn f(player: Player) -> Result<()> {
/// let locale = player.locale()?.unwrap_or_else(|| "en_us".into());
/// if let Some(found) = translations::find("myplugin.greeting", &locale)? {
///     println!("{} ({})", found.pattern, found.locale);
/// }
/// # Ok(()) }
/// ```
pub fn find(key: &str, locale: &str) -> Result<Option<Found>> {
    let mut found = None;
    raw::translations::find(key, locale, &mut |f| {
        found = Some(Found {
            pattern: string(f.pattern),
            locale: string(f.locale),
        });
    })?;
    Ok(found)
}

/// Minecraft's own English text of a key, e.g. of `block.minecraft.oak_stairs`, with its
/// placeholders (`%s`) as the language file has them: for finding things by the name players
/// see, and for logs. English only: the server has no other language, whatever a player uses;
/// send `Component::translatable` for a text in the player's own.
///
/// From any thread, also in [`Plugin::load`](crate::Plugin::load): there it waits until the
/// server has the file, which it downloads at its first start.
/// [`crate::ErrorCode::NotFound`] for a key Minecraft does not have, a plugin's included
/// ([`pattern`] knows those).
///
/// ```no_run
/// # use soulshale_plugin::{prelude::*, translations};
/// # fn f() -> Result<()> {
/// let name = translations::vanilla("item.minecraft.iron_sword")?;
/// # Ok(()) }
/// ```
pub fn vanilla(key: &str) -> Result<String> {
    raw::translations::vanilla(key)
}

/// A text as the server's console shows it, without colours and formats: translated keys in
/// English, Minecraft's and the plugins'. From [`Plugin::enable`](crate::Plugin::enable) on and
/// from any thread. The result is cut at 32 KiB, and a text of more than 256 KiB fails with
/// [`crate::ErrorCode::Limit`].
pub fn plain(text: impl Into<Text>) -> Result<String> {
    raw::translations::plain(&text.into())
}
