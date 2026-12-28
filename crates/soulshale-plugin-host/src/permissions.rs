//! Permission checks: the provider slot's answer, else the default a plugin registered, else
//! operators.

use std::collections::{BTreeSet, HashMap};
use std::sync::PoisonError;
use std::sync::atomic::Ordering;

use soulshale_abi::interop::interop_status;
use soulshale_abi::{self as abi, status};

use crate::api::{Error, Result};
use crate::{Inner, Location, PermissionCheck, Plugin};

/// What the grants and the permission provider say about a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    /// Allowed or denied on purpose.
    Set(bool),
    /// Only a default the provider keeps for the node itself.
    ByDefault(bool),
    /// The provider does not decide it, or there is none.
    Undefined,
    /// The provider cannot tell whether somebody set it.
    Unknown,
    /// The provider refused the call, failed or answered something unknown.
    Failed,
}

impl Answer {
    /// Whether the player has the node, if that is decided; a failed check denies.
    fn decided(self) -> Option<bool> {
        match self {
            Answer::Set(granted) | Answer::ByDefault(granted) => Some(granted),
            Answer::Undefined | Answer::Unknown => None,
            Answer::Failed => Some(false),
        }
    }
}

/// Runs `check`, a plugin's check of `node`. In a call that must not wait ([`crate::no_wait`])
/// it takes the lock of the provider first: `BUSY`, and nobody was asked, when another thread
/// holds it.
pub(crate) fn unless_busy<T>(
    inner: &Inner,
    player: u128,
    node: &str,
    check: impl FnOnce() -> Result<T>,
) -> Result<T> {
    if !crate::no_wait::active() || inner.grants.answer(player, node).is_some() {
        return check();
    }
    provider_unless_busy(inner, check)
}

/// Runs `check`, which asks the permission provider; in a call that must not wait as
/// [`unless_busy`] does.
fn provider_unless_busy<T>(inner: &Inner, check: impl FnOnce() -> Result<T>) -> Result<T> {
    if !crate::no_wait::active() {
        return check();
    }
    let provider = inner
        .permission
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .and_then(|provider| inner.plugin(provider.plugin));
    let _lock = match provider.as_ref().and_then(|p| p.serialized.as_ref()) {
        Some(serial) => Some(serial.lock_now().ok_or_else(|| {
            Error::new(
                interop_status::BUSY,
                "the permission provider is at work and this call must not wait",
            )
        })?),
        None => None,
    };
    check()
}

/// Whether a node was allowed or denied on purpose: one of [`abi::commands::permission`].
pub(crate) fn permission_state(inner: &Inner, player: u128, node: &str) -> Result<u32> {
    state(provider_answer(inner, player, node, None), false)
}

/// [`permission_state`] of each node of a list, an error when it fails for one. The grants of the
/// plugin `without` do not count. With `known` a node the provider cannot tell about is `UNKNOWN`.
/// In a call that must not wait it is `BUSY`, and nobody was asked, when a node needs the provider
/// and another thread holds its lock.
pub(crate) fn permission_states(
    inner: &Inner,
    player: u128,
    nodes: &[&str],
    without: Option<&str>,
    known: bool,
) -> Result<Vec<u32>> {
    let granted = inner.grants.answers(player, nodes, without);
    let check = || {
        let answer = |(node, granted): (&&str, &Option<bool>)| {
            let answer = granted.map_or_else(|| asked(inner, player, node, None), Answer::Set);
            state(answer, known)
        };
        nodes.iter().zip(&granted).map(answer).collect()
    };
    if granted.iter().all(Option::is_some) {
        return check();
    }
    provider_unless_busy(inner, check)
}

/// An answer as one of [`abi::commands::permission`]; a default is not set on purpose, and what
/// the provider cannot tell is `UNDEFINED` unless `known`.
fn state(answer: Answer, known: bool) -> Result<u32> {
    use abi::commands::permission;
    match answer {
        Answer::Set(true) => Ok(permission::ALLOW),
        Answer::Set(false) => Ok(permission::DENY),
        Answer::Unknown if known => Ok(permission::UNKNOWN),
        Answer::ByDefault(_) | Answer::Undefined | Answer::Unknown => Ok(permission::UNDEFINED),
        Answer::Failed => Err(Error::new(status::ERROR, "the permission provider failed")),
    }
}

/// The permission provider's answer, or the default (operators have every node).
pub(crate) fn has_permission(
    inner: &Inner,
    player: u128,
    node: &str,
    operator: bool,
    at: Option<Location>,
) -> bool {
    provider_answer(inner, player, node, at)
        .decided()
        .unwrap_or_else(|| default_permission(inner, node, operator))
}

/// The provider's explicit answer, else a registered default; `None` when nobody decides.
pub(crate) fn permission_answer(
    inner: &Inner,
    player: u128,
    node: &str,
    operator: bool,
    at: Option<Location>,
) -> Option<bool> {
    provider_answer(inner, player, node, at)
        .decided()
        .or_else(|| registered_default(inner, node, operator))
}

/// What the grants, else the permission provider answer.
fn provider_answer(inner: &Inner, player: u128, node: &str, at: Option<Location>) -> Answer {
    inner
        .grants
        .answer(player, node)
        .map_or_else(|| asked(inner, player, node, at), Answer::Set)
}

/// What the permission provider answers. A `soulshale.command.<sub>` node it does not decide
/// falls back to the node of the old name, `vanillite.command.<sub>` (#480), so existing
/// permission setups keep working.
fn asked(inner: &Inner, player: u128, node: &str, at: Option<Location>) -> Answer {
    let answer = provider_answer_exact(inner, player, node, at);
    if !matches!(answer, Answer::Undefined | Answer::Unknown) {
        return answer;
    }
    let Some(sub) = node.strip_prefix("soulshale.command.") else {
        return answer;
    };
    match provider_answer_exact(inner, player, &format!("vanillite.command.{sub}"), at) {
        // Then it stays what the new name is: nobody set it, or the provider cannot tell.
        Answer::Undefined => answer,
        old => old,
    }
}

/// What the permission provider answers for exactly `node`.
fn provider_answer_exact(inner: &Inner, player: u128, node: &str, at: Option<Location>) -> Answer {
    // Copied out: no lock is held while the provider runs (another thread may wait for it).
    let (plugin, check, user) = {
        let provider = inner
            .permission
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(provider) = provider.as_ref() else {
            return Answer::Undefined;
        };
        let Some(plugin) = inner.plugin(provider.plugin) else {
            return Answer::Undefined;
        };
        (plugin, provider.check, provider.user)
    };
    let mut answer = abi::commands::permission::UNDEFINED;
    // A pure query: it may nest into a call of the provider running on this thread (a command
    // its task dispatches for a player).
    let s = plugin.call_query("permission check", || {
        let uuid = abi::Uuid::from_u128(player);
        let node = abi::Str::new(node);
        let location = at.and_then(|at| {
            let [x, y, z] = at.pos;
            Some(abi::Location {
                world: inner.server()?.api().current_handle(at.world)?,
                pos: abi::Vec3 { x, y, z },
                yaw: at.yaw,
                pitch: at.pitch,
            })
        });
        let ptr = location
            .as_ref()
            .map_or(std::ptr::null(), std::ptr::from_ref);
        // SAFETY: the provider owns both functions' user data. The optional location,
        // node and output stay valid until the selected function returns.
        unsafe {
            match check {
                PermissionCheck::Plain(f) => f(user.0, uuid, node, &raw mut answer),
                PermissionCheck::Located(f) => f(user.0, uuid, node, ptr, &raw mut answer),
            }
        }
    });
    if s != status::OK {
        return Answer::Failed;
    }
    match answer {
        abi::commands::permission::ALLOW => Answer::Set(true),
        abi::commands::permission::DENY => Answer::Set(false),
        abi::commands::permission::UNDEFINED => Answer::Undefined,
        abi::commands::permission::ALLOW_BY_DEFAULT => Answer::ByDefault(true),
        abi::commands::permission::DENY_BY_DEFAULT => Answer::ByDefault(false),
        abi::commands::permission::UNKNOWN => Answer::Unknown,
        _ => Answer::Failed,
    }
}

/// Who has a node without a provider's answer: its registered default, else operators.
/// Bukkit's command permissions with the default `TRUE` (`CommandPermissions`): everyone has
/// them unless a plugin registers the node otherwise or the permission provider decides.
pub(crate) const DEFAULT_TRUE: [&str; 2] = ["bukkit.command.plugins", "bukkit.command.version"];

pub(crate) fn default_permission(inner: &Inner, node: &str, operator: bool) -> bool {
    registered_default(inner, node, operator)
        .unwrap_or_else(|| DEFAULT_TRUE.contains(&node) || operator)
}

/// Who has a registered permission node when no provider decides.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NodeDefault {
    /// The plugin that registered it.
    pub(crate) plugin: u32,
    /// One of [`abi::commands::permission_default`].
    pub(crate) fallback: u32,
}

/// The first parts of the nodes the server itself checks, as [`namespace`] writes them.
const SERVER_NODES: [&str; 6] = [
    "minecraft",
    "bukkit",
    "spigot",
    "paper",
    "soulshale",
    "vanillite",
];

/// A plugin's name or a node's first part without what authors write in different ways:
/// `My-Plugin`, `my_plugin` and `myplugin` are one.
fn namespace(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric() || *c == '*')
        .flat_map(char::to_lowercase)
        .collect()
}

/// Whether `plugin` may decide who has `node`: a child plugin (one that runs in a sandbox) may
/// not for the server's nodes, wildcards and nodes named after another plugin.
pub(crate) fn check_node(inner: &Inner, plugin: &Plugin, node: &str) -> Result<()> {
    if plugin.parent.is_none() {
        return Ok(());
    }
    let first = namespace(node.split('.').next().unwrap_or_default());
    let denied = |whose: &str| {
        Err(Error::new(
            status::DENIED,
            format!("the permission node {node} belongs to {whose}"),
        ))
    };
    if first.is_empty() || first.contains('*') || SERVER_NODES.contains(&first.as_str()) {
        return denied("the server");
    }
    let named = |name: &str| namespace(name) == first;
    let other = inner
        .plugins
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|p| p.local != plugin.local && !p.removed.load(Ordering::Acquire))
        .any(|p| named(p.id()) || named(&p.manifest.name));
    let hosted = || {
        let hosted = inner.hosted.read().unwrap_or_else(PoisonError::into_inner);
        hosted.iter().flat_map(|(_, h)| h).any(|p| named(&p.name))
    };
    if other || hosted() {
        return denied("another plugin");
    }
    Ok(())
}

impl crate::PluginHost {
    /// Whether a player has a permission node: the permission provider decides; without one
    /// or when it does not decide, operators have every node.
    pub fn has_permission(&self, player: u128, node: &str, operator: bool) -> bool {
        self.has_permission_at(player, node, operator, None)
    }

    /// Checks a node with the player's original command location when available.
    pub fn has_permission_at(
        &self,
        player: u128,
        node: &str,
        operator: bool,
        at: Option<Location>,
    ) -> bool {
        has_permission(&self.inner, player, node, operator, at)
    }

    /// The permission provider's explicit answer for a node, else the default a plugin
    /// registered for it; `None` when nobody decides it (the caller's own default applies).
    pub fn permission_answer(&self, player: u128, node: &str, operator: bool) -> Option<bool> {
        self.permission_answer_at(player, node, operator, None)
    }

    /// The explicit answer with the player's original command location when available.
    pub fn permission_answer_at(
        &self,
        player: u128,
        node: &str,
        operator: bool,
        at: Option<Location>,
    ) -> Option<bool> {
        permission_answer(&self.inner, player, node, operator, at)
    }

    /// `caller` grants (`value`) or denies nodes to a player until the server tick `until`
    /// (`None`: until revoked), answered before the permission provider; the grant's handle. A
    /// child plugin decides only over nodes of its own ([`check_node`]) and has at most
    /// [`crate::quota::GRANTS`] granted nodes for each player; one it may not have refuses them all.
    pub fn grant_permissions(
        &self,
        caller: &crate::api::Caller<'_>,
        player: u128,
        nodes: Nodes,
        value: bool,
        until: Option<u64>,
    ) -> Result<u64> {
        let grants = &self.inner.grants;
        if let Some(plugin) = caller.plugin().filter(|_| caller.sandboxed()) {
            // Only the first part of a node decides, and a list mostly has nodes of one plugin.
            let mut allowed = None;
            for node in nodes.as_slice() {
                let first = node.split('.').next();
                if allowed != Some(first) {
                    check_node(&self.inner, plugin, node)?;
                    allowed = Some(first);
                }
            }
            if grants.count(caller.id(), player) + nodes.as_slice().len() > crate::quota::GRANTS {
                return Err(Error::new(
                    status::LIMIT,
                    format!(
                        "a sandboxed plugin has at most {} granted nodes for one player",
                        crate::quota::GRANTS
                    ),
                ));
            }
        }
        Ok(grants.add(caller.id(), player, nodes, value, until))
    }

    /// Ends a plugin's grant; what it granted, `None` when it ended already.
    pub fn revoke_permission(&self, plugin: &str, grant: u64) -> Option<EndedGrant> {
        self.inner.grants.revoke(plugin, grant)
    }

    /// Ends the grants that run out at or before the server tick `tick`; one atomic load
    /// while there are none.
    pub fn expire_permissions(&self, tick: u64) -> Vec<EndedGrant> {
        self.inner.grants.expire(tick)
    }

    /// What the permission provider announced since the last call (`permissions_changed`);
    /// one atomic load while there is nothing.
    pub fn take_announced_permissions(&self) -> Option<PermissionAnnouncement> {
        let announced = &self.inner.announced_permissions;
        if !announced.any.load(Ordering::Acquire) {
            return None;
        }
        let mut pending = announced
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        announced.any.store(false, Ordering::Release);
        Some(std::mem::take(&mut *pending))
    }

    /// Ends a disabled plugin's grants; what they granted.
    pub fn drop_plugin_grants(&self, plugin: &str) -> Vec<EndedGrant> {
        self.inner.grants.drop_plugin(plugin)
    }
}

impl Inner {
    /// Notes for the next tick that the answers of the permission provider `local` may have
    /// changed for `player` (`None`: for everybody).
    pub(crate) fn announce_permissions(
        &self,
        local: u32,
        player: Option<u128>,
        commands: bool,
    ) -> Result<()> {
        let provides = self
            .permission
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|p| p.plugin == local);
        if !provides {
            return Err(Error::new(
                status::DENIED,
                "only the permission provider announces changed permissions",
            ));
        }
        let announced = &self.announced_permissions;
        let mut pending = announced
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let noted = match player {
            Some(player) => pending.players.entry(player).or_default(),
            None => pending.everybody.get_or_insert_default(),
        };
        *noted |= commands;
        announced.any.store(true, Ordering::Release);
        Ok(())
    }

    /// Forgets the defaults plugin `local` registered.
    pub(crate) fn drop_permission_defaults(&self, local: u32) {
        self.permission_defaults
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|_, d| d.plugin != local);
    }
}

/// The default a plugin registered for a node.
pub(crate) fn registered_default(inner: &Inner, node: &str, operator: bool) -> Option<bool> {
    let defaults = inner
        .permission_defaults
        .read()
        .unwrap_or_else(PoisonError::into_inner);
    match defaults.get(node)?.fallback {
        abi::commands::permission_default::TRUE => Some(true),
        abi::commands::permission_default::FALSE => Some(false),
        abi::commands::permission_default::NOT_OP => Some(!operator),
        _ => Some(operator),
    }
}

/// Whose permissions the provider announced as changed, and whether they get their command
/// trees again.
#[derive(Debug, Default)]
pub struct PermissionAnnouncement {
    everybody: Option<bool>,
    players: HashMap<u128, bool>,
}

impl PermissionAnnouncement {
    /// `None`: nothing changed for `player`; else whether it gets its command tree again.
    pub fn concerns(&self, player: u128) -> Option<bool> {
        let own = self.players.get(&player).copied();
        // `Some(false)` counts as announced: the larger of both.
        self.everybody.max(own)
    }
}

/// The announcements since the last tick.
#[derive(Debug)]
pub(crate) struct Announced {
    any: std::sync::atomic::AtomicBool,
    pending: crate::lockcheck::CheckedMutex<PermissionAnnouncement>,
}

impl Default for Announced {
    fn default() -> Self {
        Announced {
            any: std::sync::atomic::AtomicBool::new(false),
            pending: crate::lockcheck::CheckedMutex::new(
                "host.announced_permissions",
                PermissionAnnouncement::default(),
            ),
        }
    }
}

/// The longest permission node of a list in bytes.
const MAX_NODE: usize = 256;

/// The most nodes of one list.
const MAX_NODES: usize = 4096;

/// `INVALID` for an empty or too long list of nodes.
pub(crate) fn check_count(nodes: usize) -> Result<()> {
    if nodes == 0 || nodes > MAX_NODES {
        return Err(Error::invalid(format!(
            "a list has 1 to {MAX_NODES} permission nodes"
        )));
    }
    Ok(())
}

/// `INVALID` for a node that is empty or too long.
pub(crate) fn check_names(nodes: &[&str]) -> Result<()> {
    if nodes.iter().any(|n| n.is_empty() || n.len() > MAX_NODE) {
        return Err(Error::invalid(format!(
            "a permission node has 1 to {MAX_NODE} bytes"
        )));
    }
    Ok(())
}

/// The permission nodes of one grant, each once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nodes(std::sync::Arc<[String]>);

impl Nodes {
    /// The nodes of a list, sorted and without duplicates; `INVALID` for an empty or too long
    /// list and for a node that is empty or too long. Nothing is copied before that is known.
    pub fn new(nodes: &[&str]) -> Result<Self> {
        check_count(nodes.len())?;
        check_names(nodes)?;
        let mut nodes = nodes.to_vec();
        nodes.sort_unstable();
        nodes.dedup();
        Ok(Nodes(nodes.into_iter().map(str::to_owned).collect()))
    }

    /// The nodes in order.
    pub fn as_slice(&self) -> &[String] {
        &self.0
    }

    fn contains(&self, node: &str) -> bool {
        self.0.binary_search_by(|n| n.as_str().cmp(node)).is_ok()
    }
}

/// Permissions a plugin granted or denied a player (`commands.grant`, `commands.grant_many`).
#[derive(Debug, Clone)]
struct Grant {
    id: u64,
    plugin: String,
    nodes: Nodes,
    value: bool,
    /// The server tick it runs out at; `None`: until revoked.
    until: Option<u64>,
}

/// The plugins' grants: answered before the permission provider. Without grants a check costs
/// one atomic load, else it looks only at the grants of its player.
#[derive(Debug)]
pub(crate) struct Grants {
    any: std::sync::atomic::AtomicBool,
    table: crate::lockcheck::CheckedRwLock<Table>,
}

#[derive(Debug, Default)]
struct Table {
    /// The handle of the newest grant.
    last: u64,
    /// Each player's grants, the oldest first; no entry without one.
    players: HashMap<u128, Vec<Grant>>,
    /// The player of each grant.
    player_of: HashMap<u64, u128>,
    /// The tick and the handle of each grant that runs out.
    ends: BTreeSet<(u64, u64)>,
}

impl Table {
    fn of(&self, player: u128) -> &[Grant] {
        self.players.get(&player).map_or(&[], Vec::as_slice)
    }

    /// Takes the grants of `players` that `gone` names, the oldest first.
    fn take(&mut self, players: &[u128], gone: impl Fn(&Grant) -> bool) -> Vec<EndedGrant> {
        let mut ended = Vec::new();
        for player in players {
            let Some(own) = self.players.get_mut(player) else {
                continue;
            };
            for grant in own.extract_if(.., |g| gone(g)) {
                self.player_of.remove(&grant.id);
                if let Some(tick) = grant.until {
                    self.ends.remove(&(tick, grant.id));
                }
                ended.push((grant.id, (*player, grant.nodes)));
            }
            if own.is_empty() {
                self.players.remove(player);
            }
        }
        ended.sort_unstable_by_key(|(id, _)| *id);
        ended.into_iter().map(|(_, grant)| grant).collect()
    }
}

/// A grant that ended: the player and the nodes.
pub type EndedGrant = (u128, Nodes);

impl Default for Grants {
    fn default() -> Self {
        Grants {
            any: std::sync::atomic::AtomicBool::new(false),
            table: crate::lockcheck::CheckedRwLock::new("host.grants", Table::default()),
        }
    }
}

impl Grants {
    /// The newest grant's answer for a node of a player.
    pub(crate) fn answer(&self, player: u128, node: &str) -> Option<bool> {
        if !self.any.load(Ordering::Acquire) {
            return None;
        }
        let table = self.table.read().unwrap_or_else(PoisonError::into_inner);
        let mut newest = table.of(player).iter().rev();
        newest.find(|g| g.nodes.contains(node)).map(|g| g.value)
    }

    /// [`Self::answer`] for each node of a list, without the grants of the plugin `without`.
    fn answers(&self, player: u128, nodes: &[&str], without: Option<&str>) -> Vec<Option<bool>> {
        if !self.any.load(Ordering::Acquire) {
            return vec![None; nodes.len()];
        }
        let table = self.table.read().unwrap_or_else(PoisonError::into_inner);
        let counts = |g: &&Grant| Some(g.plugin.as_str()) != without;
        let newest: Vec<&Grant> = table.of(player).iter().rev().filter(counts).collect();
        let answer = |node: &&str| newest.iter().find(|g| g.nodes.contains(node));
        nodes.iter().map(|n| answer(n).map(|g| g.value)).collect()
    }

    /// How many nodes a plugin's grants for a player hold.
    pub(crate) fn count(&self, plugin: &str, player: u128) -> usize {
        let table = self.table.read().unwrap_or_else(PoisonError::into_inner);
        let own = table.of(player).iter().filter(|g| g.plugin == plugin);
        own.map(|g| g.nodes.as_slice().len()).sum()
    }

    /// Adds a grant; its handle.
    pub(crate) fn add(
        &self,
        plugin: &str,
        player: u128,
        nodes: Nodes,
        value: bool,
        until: Option<u64>,
    ) -> u64 {
        let mut table = self.table.write().unwrap_or_else(PoisonError::into_inner);
        table.last += 1;
        let id = table.last;
        table.players.entry(player).or_default().push(Grant {
            id,
            plugin: plugin.to_owned(),
            nodes,
            value,
            until,
        });
        table.player_of.insert(id, player);
        if let Some(tick) = until {
            table.ends.insert((tick, id));
        }
        self.any.store(true, Ordering::Release);
        id
    }

    /// Changes the table while there are grants; what ended.
    fn end(&self, take: impl FnOnce(&mut Table) -> Vec<EndedGrant>) -> Vec<EndedGrant> {
        if !self.any.load(Ordering::Acquire) {
            return Vec::new();
        }
        let mut table = self.table.write().unwrap_or_else(PoisonError::into_inner);
        let ended = take(&mut table);
        self.any.store(!table.players.is_empty(), Ordering::Release);
        ended
    }

    /// Removes a plugin's grant by its handle.
    pub(crate) fn revoke(&self, plugin: &str, id: u64) -> Option<EndedGrant> {
        let ended = self.end(|table| {
            let player = table.player_of.get(&id).copied();
            table.take(player.as_slice(), |g| g.id == id && g.plugin == plugin)
        });
        ended.into_iter().next()
    }

    /// Removes the grants that run out at or before `tick`.
    pub(crate) fn expire(&self, tick: u64) -> Vec<EndedGrant> {
        self.end(|table| {
            let due = table.ends.range(..=(tick, u64::MAX));
            let mut players: Vec<u128> = due
                .filter_map(|(_, id)| table.player_of.get(id).copied())
                .collect();
            players.sort_unstable();
            players.dedup();
            table.take(&players, |g| g.until.is_some_and(|t| t <= tick))
        })
    }

    /// Removes a plugin's grants.
    pub(crate) fn drop_plugin(&self, plugin: &str) -> Vec<EndedGrant> {
        self.end(|table| {
            let players: Vec<u128> = table.players.keys().copied().collect();
            table.take(&players, |g| g.plugin == plugin)
        })
    }

    /// Removes a player's grants (it left).
    pub(crate) fn drop_player(&self, player: u128) {
        self.end(|table| table.take(&[player], |_| true));
    }
}
