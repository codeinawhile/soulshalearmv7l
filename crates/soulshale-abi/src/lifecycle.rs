//! `soulshale.lifecycle`: the plugin's own folder, the other plugins and the services plugins
//! offer each other.

use super::prelude::*;

decl! {
    types {
        /// Since 1.3. Takes how a change of a plugin ended ([`ChangeSpec::done`]), on the global
        /// owner.
        pub type ChangeFn =
            unsafe extern "C" fn(user: *mut c_void, ctx: Ctx, end: *const PluginChange) -> Status;
    }
    consts {
        /// Since 1.3. What a plugin does ([`PluginStatus::state`]).
        pub mod plugin_state: u32 {
            /// It runs.
            RUNNING = 0,
            /// It is turned off.
            DISABLED = 1,
            /// It did not start, or crashed; [`PluginStatus::reason`] says why.
            FAILED = 2,
            /// It starts with the next start of the server.
            NEXT_START = 3,
            /// It loads right now, or waits for its last calls to end before it does.
            STARTING = 4,
        }
        /// Since 1.3. How a change of a plugin ended ([`PluginChange::result`]).
        pub mod change_result: u32 {
            /// It is off, also after a restart.
            OFF = 0,
            /// It runs.
            ON = 1,
            /// It runs from the next start of the server on; [`PluginChange::text`] says what of
            /// it is read only then.
            NEXT_START = 2,
            /// It was not turned on, off or loaded; [`PluginChange::text`] says why.
            FAILED = 3,
        }
    }
    structs {
        /// An enabled plugin (`plugins`).
        pub struct PluginEntry {
            /// Size of this record in bytes.
            pub size: u32,
            /// Its id.
            pub id: Str,
            /// Its version.
            pub version: Str,
        }
        /// A service another plugin offers (`find_service`).
        pub struct ServiceInfo {
            /// Size of this record in bytes.
            pub size: u32,
            /// The version it was offered with.
            pub version: u32,
            /// The table (any `repr(C)` record the plugins agree on).
            pub table: Ptr,
        }
        /// Since 1.3. A plugin, whether it runs or not (`all_plugins`).
        pub struct PluginStatus {
            /// Size of this record in bytes.
            pub size: u32,
            /// One of [`plugin_kind`](crate::interop::plugin_kind).
            pub kind: u32,
            /// One of [`plugin_state`].
            pub state: u32,
            /// Its id; the name of a hosted plugin.
            pub id: Str,
            /// Names it for `set_plugin_enabled` also when another kind has a plugin of the same
            /// id: `native:<id>`, `wasm:<id>` or `java:<name>`.
            pub key: Str,
            /// Its name.
            pub name: Str,
            /// Its version.
            pub version: Str,
            /// The section `/plugins` lists it under (`WASM`, `Bukkit`, `Paper`); empty for a
            /// native plugin.
            pub group: Str,
            /// Why it does not run, or what of a running one failed (its world generator); empty
            /// when nothing is known.
            pub reason: Str,
            /// Its file or folder, as a path in the plugins folder; empty when it is not known.
            pub file: Str,
        }
        /// Since 1.3. How a change of a plugin ended ([`ChangeFn`]).
        pub struct PluginChange {
            /// Size of this record in bytes.
            pub size: u32,
            /// One of [`change_result`].
            pub result: u32,
            /// What the operator would be told beside the result: the reason after
            /// [`change_result::FAILED`], else what to know about it (its data pack stays on, only
            /// operators can join); may be empty.
            pub text: Str,
        }
        /// Since 1.3. Who gets the end of a change (`set_plugin_enabled`, `load_plugin`).
        pub struct ChangeSpec {
            /// Size of this record in bytes.
            pub size: u32,
            /// Runs once with the end; not when the calling plugin or the server stops before.
            pub done: ChangeFn,
            /// Frees `user` after `done`, or without it.
            pub drop: Option<DropFn>,
            /// Passed to `done` and `drop`.
            pub user: *mut c_void,
        }
    }
}

output_by_pointer!(ServiceInfo);

interface! {
    /// The plugin's folder, the other plugins and services.
    pub interface Lifecycle = "soulshale.lifecycle" (1, 3), export soulshale_lifecycle {
        /// The plugin's data folder (`plugins/<id>/`), created by the host.
        fn data_dir(plugin: PluginId) -> Str [host];
        /// The enabled plugins in load order, native ones included, but no Java plugins.
        fn plugins(plugin: PluginId) -> Each<PluginEntry> [host];
        /// Offers a service to other plugins: a table of functions (any `repr(C)` record,
        /// static or alive until withdrawn) under a name and version; replaces the plugin's
        /// earlier offer of that name.
        fn provide_service(plugin: PluginId, name: Str, version: u32, table: Ptr) [host];
        /// Withdraws a service of the plugin.
        fn withdraw_service(plugin: PluginId, name: Str) [host];
        /// The newest table offered under a name; [`status::NOT_FOUND`] when nobody offers it.
        fn find_service(plugin: PluginId, name: Str) -> ServiceInfo [host];
        /// Since 1.1. Holds an empty server awake (`performance.sleep`) while `awake` is true:
        /// for work of a plugin that a sleep would interrupt (a running job), also of a plugin
        /// that is otherwise `sleep-safe`. A disabled plugin holds nothing.
        fn keep_awake(plugin: PluginId, awake: Bool) [host];
        /// Since 1.2. The id of the plugin that calls, as its `plugin.toml` has it. For a library
        /// that names things after the plugin it is built into (`<plugin id>:<name>`). Stays the
        /// same while the server runs, and works in `load` too.
        fn plugin_id(plugin: PluginId) -> Str [host];
        /// Since 1.3. Every plugin, whether it runs or not: native plugins, the plugins of the
        /// WebAssembly layer and the Java plugins. What `/soulshale plugins` shows.
        fn all_plugins(plugin: PluginId) -> Each<PluginStatus> [host];
        /// Since 1.3. Turns a plugin on or off, also for the next starts, as
        /// `/soulshale plugins enable` and `disable` do. `id` is an id, a name or a
        /// [`PluginStatus::key`]. It happens between two ticks, after the current call ended;
        /// `done` gets the end.
        ///
        /// Refused at once, without a call of `done` or `drop`: [`status::DENIED`] for a plugin
        /// that turns itself off, for a WebAssembly plugin and while `commands.blocked` has the
        /// command; [`status::NOT_FOUND`] for an unknown plugin (`done` gets it where Java plugins
        /// run: their files are looked through first); [`status::INVALID_ARGUMENT`] when several
        /// plugins have the name.
        fn set_plugin_enabled(plugin: PluginId, id: Str, on: Bool, spec: In<ChangeSpec>) [host];
        /// Since 1.3. Loads and enables the jar `file` of the plugins folder (`Shop.jar`, a file
        /// name without a folder), as `/soulshale plugins load` does. Only for Java plugins: a new
        /// native plugin loads at the next start. Else as `set_plugin_enabled`, with
        /// [`status::INVALID_ARGUMENT`] for anything that is no name of a jar and
        /// [`status::UNSUPPORTED`] when nothing runs Java plugins.
        fn load_plugin(plugin: PluginId, file: Str, spec: In<ChangeSpec>) [host];
    }
}

unit!(Lifecycle);
