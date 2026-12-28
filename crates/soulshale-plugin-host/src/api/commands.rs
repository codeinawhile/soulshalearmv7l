//! `soulshale.commands`: the host side of [`soulshale_abi::commands`].

#[allow(
    unused_imports,
    clippy::wildcard_imports,
    reason = "the generated code names the types of the definition"
)]
use soulshale_abi::commands::*;
#[allow(
    unused_imports,
    clippy::wildcard_imports,
    reason = "the generated code names the definition's types"
)]
use soulshale_abi::{
    Aabb, BlockBox, BlockPos, BlockState, Bool, Bytes, Ctx, DataValue, Each, In, InOut, ItemStack,
    Items, ItemsMut, Key, Location, Opt, Owner, PluginId, Ptr, Str, Text, Uuid, Value, Vec3,
    WorldHandle,
};

soulshale_abi::soulshale_commands!(crate::api::generate::host_interface {
    global CommandsGlobal, read CommandsRead, write CommandsWrite, host CommandsHost;
});

use std::sync::PoisonError;

use soulshale_abi::status;

use crate::api::{Error, HostCall, Result};
use crate::permissions::{NodeDefault, check_node};
use crate::programs::ProgramLine;
use crate::{Inner, Plugin};

/// The longest permission node in bytes.
const MAX_NODE: usize = 256;

/// The sender's record without what one of an older size lacks: a line that waits copies it, which
/// must not read past the end of the plugin's.
fn whole(from: &Sender) -> Sender {
    let answers = from.size as usize >= std::mem::offset_of!(Sender, typed);
    Sender {
        size: from.size,
        kind: from.kind,
        entity: from.entity,
        world: from.world,
        pos: from.pos,
        answer: if answers { from.answer } else { 0 },
        // Never what the plugin says.
        typed: soulshale_abi::commands::typed::NO,
    }
}

/// `commands.run`. On a view that cannot let the line run in its place, the line waits for the
/// world's next apply point ([`super::write_behind`]): it answers at once whether its command
/// is known and parses, with no successes and no result, and a line that does not parse tells
/// the sender now and never runs.
pub(crate) fn run_or_queue(
    raw: Ctx,
    world: WorldHandle,
    from: &Sender,
    line: &str,
) -> Result<CommandResult> {
    let from = &whole(from);
    if from.kind != sender::PROGRAM {
        return run_in_turn(raw, world, from, line, None);
    }
    let mut caller = None;
    super::with_context(raw, |ctx| {
        caller = Inner::resolve(ctx.plugin.abi_id);
        Ok(())
    })?;
    let (inner, plugin) = caller.ok_or_else(Error::wrong_phase)?;
    // Before 1.17 the record ends before `typed`.
    if (from.size as usize) < std::mem::offset_of!(Sender, typed) {
        return Err(Error::invalid("the sender record is too short"));
    }
    let run = inner.programs.run(&plugin, from.answer, line)?;
    // For the world's side: which line of the program it is.
    let from = Sender {
        entity: Uuid::from_u128(u128::from(run.line().number())),
        ..*from
    };
    let result = run_in_turn(raw, world, &from, line, Some(run.line()));
    run.answer(result.as_ref().ok());
    result
}

/// [`run_or_queue`] of a line, which is `program`'s if it is one's.
fn run_in_turn(
    raw: Ctx,
    world: WorldHandle,
    from: &Sender,
    line: &str,
    program: Option<&ProgramLine>,
) -> Result<CommandResult> {
    use super::write_behind::QueuedWrite;
    let mut answer = None;
    super::write_or_queue(
        raw,
        super::Subject::World(world),
        |w| CommandsWrite::run(w, world, from, line),
        |_, w| {
            let ahead = w.command_ahead(from, line).ok_or_else(Error::wrong_owner)?;
            let (from, line) = (*from, line.to_owned());
            // What does not parse had its turn.
            let program = program.filter(|p| ahead.parsed != 0 || !p.start()).cloned();
            let write: QueuedWrite = Box::new(move |w: &mut dyn super::World| {
                if ahead.parsed == 0 || program.as_ref().is_some_and(ProgramLine::is_closed) {
                    return Ok(());
                }
                let result = CommandsWrite::run(w, world, &from, &line)?;
                if let Some(program) = &program {
                    program.ran(&result);
                }
                Ok(())
            });
            Ok((ahead, (None, Vec::new(), write)))
        },
        |result| {
            answer = Some(result);
            Ok(())
        },
    )?;
    answer.ok_or_else(Error::wrong_owner)
}

impl Inner {
    /// Registers who has a permission node when no provider decides. A child plugin does so
    /// only for a node of its own ([`check_node`]) that no other plugin registered.
    pub(crate) fn register_permission(
        &self,
        plugin: &Plugin,
        node: &str,
        fallback: u32,
    ) -> Result<()> {
        if node.is_empty() || node.len() > MAX_NODE {
            return Err(Error::invalid("a permission node has 1 to 256 bytes"));
        }
        if fallback > permission_default::NOT_OP {
            return Err(Error::invalid("unknown permission default"));
        }
        check_node(self, plugin, node)?;
        let mut defaults = self
            .permission_defaults
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        if plugin.parent.is_some() && defaults.get(node).is_some_and(|d| d.plugin != plugin.local) {
            return Err(Error::new(
                status::DENIED,
                format!("another plugin registered the permission node {node}"),
            ));
        }
        if !defaults.contains_key(node) {
            let own = || defaults.values().filter(|d| d.plugin == plugin.local);
            crate::quota::node(plugin, || own().count())?;
        }
        let default = NodeDefault {
            plugin: plugin.local,
            fallback,
        };
        defaults.insert(node.to_owned(), default);
        Ok(())
    }
}

impl CommandsHost for HostCall<'_> {
    fn add(&self, spec: &CommandSpec) -> Result<()> {
        // Also after `load`: the server adds the tree in its next tick.
        if !self.inner.may_register(self.plugin) && !self.inner.is_running() {
            return Err(Error::wrong_phase());
        }
        self.inner.commands.register(self.inner, self.plugin, spec)
    }

    fn register_permission(&self, node: &str, fallback: u32) -> Result<()> {
        self.inner.register_permission(self.plugin, node, fallback)
    }

    fn has_permission(&self, player: Uuid, node: &str) -> Result<bool> {
        let server = self.inner.server().ok_or_else(Error::wrong_phase)?;
        let player = player.to_u128();
        let operator = server.is_operator(player);
        crate::permissions::unless_busy(self.inner, player, node, || {
            Ok(crate::permissions::has_permission(
                self.inner, player, node, operator, None,
            ))
        })
    }

    fn permission_state(&self, player: Uuid, node: &str) -> Result<u32> {
        self.inner.server().ok_or_else(Error::wrong_phase)?;
        let player = player.to_u128();
        crate::permissions::unless_busy(self.inner, player, node, || {
            crate::permissions::permission_state(self.inner, player, node)
        })
    }

    fn permission_states(
        &self,
        player: Uuid,
        nodes: &[Str],
        flags: u32,
        out: &mut [u32],
    ) -> Result<()> {
        use crate::permissions::{check_count, check_names, permission_states};
        self.inner.server().ok_or_else(Error::wrong_phase)?;
        if flags & !(permission_flag::WITHOUT_OWN_GRANTS | permission_flag::KNOWN) != 0 {
            return Err(Error::invalid("unknown permission flags"));
        }
        check_count(nodes.len())?;
        if out.len() != nodes.len() {
            return Err(Error::invalid("one state per permission node is needed"));
        }
        let nodes = nodes
            .iter()
            // SAFETY: the strings of the list the plugin passed, valid for the call.
            .map(|node| unsafe { crate::api::record_str(*node) })
            .collect::<Result<Vec<_>>>()?;
        check_names(&nodes)?;
        let without = (flags & permission_flag::WITHOUT_OWN_GRANTS != 0).then(|| self.plugin.id());
        let known = flags & permission_flag::KNOWN != 0;
        let states = permission_states(self.inner, player.to_u128(), &nodes, without, known)?;
        out.copy_from_slice(&states);
        Ok(())
    }

    fn permissions_changed(&self, player: Option<&Uuid>, commands: bool) -> Result<()> {
        self.inner
            .announce_permissions(self.plugin.local, player.map(|p| p.to_u128()), commands)
    }

    fn remove(&self, name: &str) -> Result<bool> {
        Ok(self.inner.commands.remove(self.plugin.local, name))
    }

    fn taken_commands(&self, out: &mut dyn FnMut(&TakenCommand)) -> Result<()> {
        for taken in &self.inner.commands.taken(self.inner, self.plugin.local) {
            out(&TakenCommand {
                size: soulshale_abi::size_of::<TakenCommand>(),
                name: Str::new(&taken.name),
                owner: Str::new(&taken.owner),
                given: Str::new(&taken.given),
            });
        }
        Ok(())
    }

    fn open_sender(&self, spec: &ProgramSender) -> Result<u64> {
        self.inner.programs.open(self.inner, self.plugin, spec)
    }

    fn close_sender(&self, sender: u64) -> Result<()> {
        self.inner.programs.close(self.plugin, sender)
    }

    fn sender_name(&self, sender: u64) -> Result<String> {
        self.inner.programs.name(self.plugin, sender)
    }

    fn sender_has_permission(&self, sender: u64, node: &str) -> Result<bool> {
        self.inner
            .programs
            .has_permission(self.plugin, sender, node)
    }

    fn select(
        &self,
        ctx: &mut crate::context::CallCtx<'_, '_>,
        kind: u32,
        text: &str,
        out: &mut dyn FnMut(&Uuid),
    ) -> Result<()> {
        let players = match kind {
            arg::PLAYERS => true,
            arg::ENTITIES => false,
            _ => return Err(Error::invalid("only players and entities are selected")),
        };
        let world = ctx.world.as_deref_mut().filter(|_| ctx.command);
        let world = world
            .ok_or_else(|| Error::new(status::WRONG_PHASE, "only a running command selects"))?;
        for found in world.select(players, text)? {
            out(&Uuid::from_u128(found));
        }
        Ok(())
    }
}

/// Unused: keeps the status module named for the definition's documentation.
const _: i32 = status::OK;
