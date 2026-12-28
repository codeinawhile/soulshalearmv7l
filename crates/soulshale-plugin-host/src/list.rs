//! Which plugins there are and what they ask of the server: the list `/plugins`, `/version` and
//! Query show, with the plugins other plugins host.

use std::sync::PoisonError;
use std::sync::atomic::Ordering;

use crate::children::PAUSED;
use crate::switch::{TURNED_OFF, TargetKind};
use crate::{Inner, Plugin, PluginHost, off};

/// What a plugin does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PluginState {
    /// It runs.
    Running,
    /// It is turned off.
    #[default]
    Disabled,
    /// It did not start, or crashed.
    Failed,
    /// It starts with the next start of the server.
    NextStart,
    /// It is being loaded.
    Starting,
}

/// A plugin as `/plugins`, `/version <plugin>` and Query show it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginEntry {
    /// Its id; the name of a hosted one.
    pub id: String,
    /// What it is.
    pub kind: TargetKind,
    /// What it does. [`PluginHost::list`] says [`PluginState::Disabled`] of a hosted plugin that
    /// does not run, [`PluginHost::overview`] knows more.
    pub state: PluginState,
    /// The section it is listed under: `None` for native Soulshale plugins, else the group the
    /// hosting plugin reported (`Bukkit`).
    pub group: Option<String>,
    /// Its name.
    pub name: String,
    /// Its version.
    pub version: String,
    /// Its description; may be empty.
    pub description: String,
    /// Its authors.
    pub authors: Vec<String>,
    /// Its website; may be empty.
    pub website: String,
    /// Whether it is enabled.
    pub enabled: bool,
    /// Why it is disabled when the server knows (a failed load, a crash), or, while it is
    /// enabled, what of it failed (its world generator); else empty.
    pub reason: String,
    /// Its file or folder in the plugins folder, only from [`PluginHost::overview`]; empty when
    /// it is not known.
    pub file: String,
}

impl PluginEntry {
    /// `<kind>:<id>`, which names it among the plugins of all kinds ([`crate::Target::key`]).
    pub fn key(&self) -> String {
        match self.kind {
            TargetKind::Native => off::key(None, &self.id),
            TargetKind::Child => {
                off::key(Some(self.group.as_deref().unwrap_or("plugin")), &self.id)
            }
            TargetKind::Hosted => format!("java:{}", self.id),
        }
    }
}

/// The longest reason in bytes.
const MAX_REASON: usize = 512;

impl PluginHost {
    pub(crate) fn is_loaded(&self, id: &str) -> bool {
        self.inner
            .plugins
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|p| p.id() == id && p.enabled.load(Ordering::Acquire))
    }

    /// Ids of the enabled plugins in load order.
    pub fn plugins(&self) -> Vec<String> {
        self.inner
            .plugins
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|p| p.enabled.load(Ordering::Acquire))
            .map(|p| p.id().to_owned())
            .collect()
    }

    /// Whether the plugin `id` runs and hosts plugins (`set_hosted_plugins`).
    pub fn hosts_plugins(&self, id: &str) -> bool {
        let Some(plugin) = self.inner.native(id).filter(|p| p.runs()) else {
            return false;
        };
        let hosted = self.inner.hosted.read();
        let hosted = hosted.unwrap_or_else(PoisonError::into_inner);
        hosted.iter().any(|(host, _)| *host == plugin.local)
    }

    /// Whether an enabled plugin holds an empty server awake right now
    /// (`lifecycle.keep_awake`, work in progress that a sleep would interrupt).
    pub fn holds_awake(&self) -> bool {
        self.inner
            .plugins
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|p| p.enabled.load(Ordering::Acquire) && p.keeps_awake.load(Ordering::Relaxed))
    }

    /// Ids of the enabled plugins that keep a server awake (`performance.sleep`): all but the
    /// ones whose `plugin.toml` says `sleep-safe = true`. Plugins a native plugin hosts (the
    /// Paper/Spigot layer's) never say so: their schedulers expect ticks.
    pub fn plugins_keeping_awake(&self) -> Vec<String> {
        self.inner
            .plugins
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|p| p.enabled.load(Ordering::Acquire) && !p.manifest.sleep_safe)
            .map(|p| p.id().to_owned())
            .collect()
    }

    /// Whether an enabled plugin asks for values per world (`separate-values` in its
    /// `plugin.toml`).
    pub fn wants_separate_values(&self) -> bool {
        self.inner
            .plugins
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|p| p.enabled.load(Ordering::Acquire) && p.manifest.separate_values)
    }

    /// Every plugin for `/plugins`, `/version` and Query: the native plugins in load order
    /// (disabled ones too), then the plugins they host, as reported. A hosted plugin counts as
    /// disabled while its host is. A plugin whose world generator failed carries the reason.
    pub fn list(&self) -> Vec<PluginEntry> {
        let mut list = self.entries();
        for failure in self.generator_failures() {
            if let Some(entry) = list
                .iter_mut()
                .find(|e| e.name == failure.plugin && e.reason.is_empty())
            {
                entry.reason = failure.reason();
            }
        }
        list
    }

    /// [`Self::list`] with all that is known of each plugin: also the native plugins that are
    /// being loaded, what the managers of the others tell, and the files. For
    /// `/soulshale plugins` and `lifecycle.all_plugins`; asks the managers.
    pub fn overview(&self) -> Vec<PluginEntry> {
        let mut list = self.list();
        let packages = self.packages();
        for package in &packages {
            let id = &package.manifest.id;
            let same = |e: &&mut PluginEntry| e.kind == TargetKind::Native && e.id == *id;
            let state = self.inner.switching(id).then_some(PluginState::Starting);
            let entry = match list.iter_mut().find(same) {
                Some(entry) => entry,
                None if state.is_some() => {
                    let manifest = &package.manifest;
                    list.push(PluginEntry {
                        id: id.clone(),
                        name: manifest.name.clone(),
                        version: manifest.version.clone(),
                        description: manifest.description.clone(),
                        authors: manifest.authors.clone(),
                        website: manifest.website.clone(),
                        state: PluginState::Starting,
                        ..PluginEntry::default()
                    });
                    let Some(entry) = list.last_mut() else {
                        continue;
                    };
                    entry
                }
                None => continue,
            };
            entry.file = package.path.to_string_lossy().into_owned();
        }
        self.add_managed(&mut list);
        for entry in &mut list {
            entry.file = self.without_folder(&entry.file, "");
            entry.reason = self.tidy(&entry.reason);
        }
        list
    }

    /// `text` as others may read it: one line without the folder the server runs in, at most
    /// [`MAX_REASON`] bytes.
    pub fn tidy(&self, text: &str) -> String {
        let line = text.lines().next().unwrap_or_default();
        let line = self.without_folder(line, "plugins/");
        let mut line = line.replace(char::is_control, " ");
        line.truncate(line.floor_char_boundary(MAX_REASON));
        line
    }

    /// `text` with `plugins` for the path of the plugins folder, and without that of the folder
    /// it is in.
    fn without_folder(&self, text: &str, plugins: &str) -> String {
        let dir = &self.inner.dir;
        let full = crate::canonical(dir);
        let mut text = text.to_owned();
        let folders = [
            (Some(full.as_path()), plugins),
            (Some(dir.as_path()), plugins),
        ];
        let around = [(full.parent(), ""), (dir.parent(), "")];
        for (folder, instead) in folders.into_iter().chain(around) {
            let folder = folder.map(|f| f.to_string_lossy()).unwrap_or_default();
            if folder.len() > 1 {
                for separator in ['/', '\\'] {
                    text = text.replace(&format!("{folder}{separator}"), instead);
                }
            }
        }
        text
    }

    fn entries(&self) -> Vec<PluginEntry> {
        let plugins = self
            .inner
            .plugins
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        let enabled = |local: u32| {
            plugins
                .get(usize::try_from(local).unwrap_or(usize::MAX))
                .is_some_and(|p| p.enabled.load(Ordering::Acquire))
        };
        let mut list: Vec<PluginEntry> = plugins
            .iter()
            .filter(|p| !p.removed.load(Ordering::Acquire))
            .map(|p| PluginEntry {
                id: p.id().to_owned(),
                kind: match p.parent {
                    None => TargetKind::Native,
                    Some(_) => TargetKind::Child,
                },
                state: self.state_of(p),
                file: String::new(),
                group: p.group.clone(),
                name: p.manifest.name.clone(),
                version: p.manifest.version.clone(),
                description: p.manifest.description.clone(),
                authors: p.manifest.authors.clone(),
                website: p.manifest.website.clone(),
                enabled: p.runs(),
                reason: p.stopped_by().unwrap_or_default(),
            })
            .collect();
        list.extend(
            self.inner
                .failed
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .map(|(_, entry)| entry.clone()),
        );
        let hosted = self
            .inner
            .hosted
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        for (host, entries) in hosted.iter() {
            let on = enabled(*host);
            list.extend(entries.iter().map(|e| PluginEntry {
                enabled: e.enabled && on,
                state: if on { e.state } else { PluginState::Disabled },
                ..e.clone()
            }));
        }
        list
    }
}

impl PluginHost {
    /// What a loaded plugin does.
    fn state_of(&self, plugin: &Plugin) -> PluginState {
        let why = plugin.stopped_by();
        if plugin.runs() {
            PluginState::Running
        } else if plugin.loading.load(Ordering::Acquire) || self.restarts(plugin.local) {
            PluginState::Starting
        } else if self.inner.off.contains(&plugin.key())
            || why.is_some_and(|why| why == TURNED_OFF || why == PAUSED)
        {
            PluginState::Disabled
        } else {
            PluginState::Failed
        }
    }

    fn restarts(&self, local: u32) -> bool {
        self.inner
            .restart
            .reloading()
            .is_some_and(|(plugin, _)| plugin == local)
    }
}

impl Inner {
    /// Replaces the plugins `local` hosts.
    pub(crate) fn set_hosted(&self, local: u32, entries: Vec<PluginEntry>) {
        // They run threads of their own: the first one may ask for a world while the handler
        // that waits for it runs already.
        if let Some(plugin) = self.plugin(local) {
            plugin.threads.store(true, Ordering::Relaxed);
        }
        let mut hosted = self.hosted.write().unwrap_or_else(PoisonError::into_inner);
        hosted.retain(|(p, _)| *p != local);
        if !entries.is_empty() {
            hosted.push((local, entries));
        }
    }
}
