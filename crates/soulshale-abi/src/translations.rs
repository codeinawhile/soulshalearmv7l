//! `soulshale.translations`: the plugins' own text keys, translated by the server for each
//! player, as Paper renders the translations plugins register with Adventure's global
//! translator. A plugin registers patterns of its keys per locale (or ships them as
//! `lang/<locale>.json` in its package); a text a player gets with such a key
//! (`{"translate": "myplugin.greeting"}`) reaches the client in the player's language: chat,
//! action bar, titles, boss bars, scoreboards, the tab list, kicks and entity names. Item stacks
//! keep their texts, as on Paper. Keys nobody registered go to the client unchanged.
//!
//! Patterns are those of Minecraft's language files: `%s` takes the next argument, `%1$s` the
//! first, `%%` is a percent sign; a pattern with any other `%` is shown as it is. A key's
//! pattern for a locale is looked up per plugin, in load order: the locale (`de_at`), its
//! language alone (`de`), the plugin's default locale, `en_us`; English locales ask `en_us`
//! before the default. The first plugin that has one wins.
//!
//! Since 1.1 plugins also read what the server has for its own console: Minecraft's English
//! texts ([`Translations::vanilla`]) and a whole text without its formatting
//! ([`Translations::plain`]).

use super::prelude::*;

decl! {
    types {}
    consts {
        /// Limits of [`Translations`].
        pub mod translation_limits: u32 {
            /// The longest JSON [`Translations::add`] takes, in bytes.
            MAX_JSON = 4_194_304,
            /// The most keys one plugin registers over all its locales.
            MAX_KEYS = 65_536,
            /// Since 1.1. The longest text [`Translations::plain`] takes, in bytes.
            MAX_TEXT = 262_144,
        }
    }
    structs {
        /// Since 1.2. A pattern and where it is from ([`Translations::find`]). Its texts are
        /// valid for the call.
        pub struct FoundPattern {
            /// Size of this record in bytes.
            pub size: u32,
            /// The pattern, with its placeholders.
            pub pattern: Str,
            /// The locale it is registered for: the asked one, or the one the search fell back
            /// to (`de` or `en_us` for `de_at`).
            pub locale: Str,
        }
    }
}

output_by_pointer!(FoundPattern);

interface! {
    /// The plugins' own text keys, translated per player, and Minecraft's texts in English.
    pub interface Translations = "soulshale.translations" (1, 2), export soulshale_translations {
        /// Adds the plugin's patterns for `locale` (Minecraft's names: `en_us`, `ru_ru`, or a
        /// language alone: `ru`): `json` is a JSON object of keys and patterns, like a
        /// Minecraft language file. A key registered before for that locale gets the new
        /// pattern. Any phase, also after `load`; the texts sent from then on use them.
        /// [`status::INVALID_ARGUMENT`] for an invalid locale or JSON that is no such object,
        /// [`status::LIMIT`] beyond [`translation_limits`].
        fn add(plugin: PluginId, locale: Str, json: Bytes) [host];
        /// The locale tried after the player's locale and language (`en_us` unless set).
        fn set_default_locale(plugin: PluginId, locale: Str) [host];
        /// Removes the plugin's patterns, those of its package's `lang/` folder included.
        fn clear(plugin: PluginId) [host];
        /// The pattern of `key` for `locale` as the server picks it for a player of that
        /// locale (over every plugin's patterns), for texts the server does not translate
        /// (items, the console). [`status::NOT_FOUND`] when no plugin has one.
        fn pattern(plugin: PluginId, key: Str, locale: Str) -> Str [host];
        /// Since 1.1. Minecraft's own text of `key` as its language file has it, with its
        /// placeholders (`%s`); English only, whatever language a player uses.
        /// Any phase, from any thread: in `load` the call waits until the server has the file,
        /// which it downloads at its first start. [`status::NOT_FOUND`] for a key Minecraft
        /// does not have, and for every key of a server without Minecraft's data.
        fn vanilla(plugin: PluginId, key: Str) -> Str [global];
        /// Since 1.1. A text as the server's console shows it, without colours and formats:
        /// translated keys in English (Minecraft's, else the plugins' patterns). Cut at 32 KiB;
        /// [`status::LIMIT`] for a text of more than [`translation_limits::MAX_TEXT`].
        fn plain(plugin: PluginId, text: Text) -> Str [global];
        /// Since 1.2. [`Translations::pattern`] with the locale the pattern is from: one element,
        /// none when no plugin has the key.
        fn find(plugin: PluginId, key: Str, locale: Str) -> Each<FoundPattern> [host];
    }
}
unit!(Translations);
