//! Restarting a plugin that hosts plugins while the server runs (`soulshale plugins reload`).
//!
//! A restart disables the plugin on the global owner, drops what it registered (event
//! handlers, packet listeners, tasks, services, channels, its hosted plugins, the permission
//! provider and its command trees), calls its `load` again on a background thread (the slow
//! part: the plugin reads its plugins from disk) and enables it in the server's next tick
//! after that. Its generators stay registered: worlds that use one keep it. Unlike the
//! development reload the library is not replaced: the plugin starts anew in the same one.

use crate::lockcheck::CheckedMutex;
use soulshale_platform::time::{Duration, Instant};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError};

use soulshale_abi::{Status, status};

use crate::{GlobalWorlds, Inner, Plugin, PluginHost};

/// A finished restart.
#[derive(Debug)]
pub struct RestartDone {
    /// The id of the restarted plugin.
    pub plugin: String,
    /// `Err` with the reason when the plugin failed to load or enable; it is disabled then.
    pub result: Result<(), String>,
    /// From the start of the restart to the end of `enable`.
    pub elapsed: Duration,
}

/// The state of the running restart.
#[derive(Default)]
pub(crate) struct Restart {
    /// Set when the background `load` returned; read once per tick.
    loaded: AtomicBool,
    running: CheckedMutex<Option<Running>>,
}

impl Restart {
    /// The local index of the plugin that is being restarted, and for how long.
    pub(crate) fn reloading(&self) -> Option<(u32, Duration)> {
        self.running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|r| (r.plugin.local, r.started.elapsed()))
    }

    #[cfg(test)]
    pub(crate) fn begin_for_test(&self, plugin: Arc<Plugin>, started: Instant) {
        *self.running.lock().unwrap_or_else(PoisonError::into_inner) = Some(Running {
            plugin,
            started,
            status: None,
        });
    }

    #[cfg(test)]
    pub(crate) fn end_for_test(&self) {
        *self.running.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

struct Running {
    plugin: Arc<Plugin>,
    started: Instant,
    /// The status of `load` once it returned.
    status: Option<Status>,
}

impl Inner {
    /// Drops what a restarted plugin registered; its generators and populators stay.
    fn drop_registrations(&self, local: u32) {
        self.drop_registered(local);
        self.translations_of_restarted(local);
        self.commands.drop_plugin(local);
    }
}

impl PluginHost {
    /// The folder the plugins are loaded from.
    pub fn dir(&self) -> &std::path::Path {
        &self.inner.dir
    }

    /// Starts a restart of plugin `id` on the global owner: disables it and drops its
    /// registrations now and loads it again on a background thread; [`Self::finish_restart`]
    /// enables it once that is done. Callers rebuild their command tree after the restart.
    ///
    /// # Errors
    /// When there is no such enabled plugin or a restart is running.
    pub fn restart(&self, id: &str, worlds: &mut dyn GlobalWorlds) -> Result<(), String> {
        let inner = &self.inner;
        let plugin = inner
            .plugins
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|p| p.id() == id)
            .cloned()
            .ok_or_else(|| format!("no plugin {id}"))?;
        if !plugin.enabled.load(Ordering::Acquire) {
            return Err(format!("plugin {id} is disabled"));
        }
        // The restart is claimed under the lock and the lock released before the plugin runs:
        // its `disable` may call back into the host (a second restart is refused, not waited
        // for). `finish_restart` takes it only once `load` returned.
        {
            let mut running = inner
                .restart
                .running
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if running.is_some() {
                return Err("a reload is running already".into());
            }
            *running = Some(Running {
                plugin: Arc::clone(&plugin),
                started: soulshale_platform::time::now(),
                status: None,
            });
        }
        inner.withhold_names(&plugin);
        worlds.lend();
        inner.plugin_state(&plugin, false, worlds);
        log::info!("Disabling plugin {id} for a reload");
        inner.begin_disable(&plugin);
        plugin.call_disable(worlds);
        plugin.stop("it is being reloaded");
        inner.drop_registrations(plugin.local);
        inner.restarting.store(plugin.local + 1, Ordering::Release);
        let host = Arc::clone(inner);
        let job = move || {
            // SAFETY: the host table is static; `load` is the validated entry.
            let status = plugin.call_always("load", || unsafe { plugin.info.load(plugin.abi_id) });
            if let Some(r) = host
                .restart
                .running
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_mut()
            {
                r.status = Some(status);
            }
            host.restart.loaded.store(true, Ordering::Release);
        };
        match inner.server() {
            Some(server) => server.spawn_background(Box::new(job)),
            None => job(),
        }
        Ok(())
    }

    /// Ends a restart whose `load` returned: enables the plugin on the global owner. Call once
    /// per tick from the global phase; one atomic load while no restart waits.
    pub fn finish_restart(&self, worlds: &mut dyn GlobalWorlds) -> Option<RestartDone> {
        let inner = &self.inner;
        if !inner.restart.loaded.swap(false, Ordering::AcqRel) {
            return None;
        }
        let running = inner
            .restart
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()?;
        inner.restarting.store(0, Ordering::Release);
        let plugin = running.plugin;
        let id = plugin.id().to_owned();
        let loaded = running.status.unwrap_or(status::ERROR);
        let result = if loaded == status::OK {
            plugin.set_stopped(None);
            plugin.enabled.store(true, Ordering::Release);
            worlds.lend();
            let enabled = inner.call_enable(&plugin, worlds);
            if enabled == status::OK {
                Ok(())
            } else {
                Err(format!("enabling it failed (status {enabled})"))
            }
        } else {
            Err(format!("loading it failed (status {loaded})"))
        };
        if let Err(e) = &result {
            log::error!("Reloading plugin {id} failed: {e}; it is disabled");
            plugin.stop(e.clone());
            inner.drop_registrations(plugin.local);
        }
        self.manager_restarted(plugin.local, &result);
        Some(RestartDone {
            plugin: id,
            result,
            elapsed: running.started.elapsed(),
        })
    }
}
