//! The mark of commands a sandboxed plugin wrote into the data of blocks, entities, items and
//! structures: they run with the limits of that plugin, whoever sets them off later.

use std::sync::Arc;

use soulshale_data::names;
use soulshale_nbt::{Compound, Tag};
use soulshale_worldgen::template::structure::StructureTemplate;

use crate::item::ItemStack;

/// The key of our own in the data of a command block, its minecart, a sign or a structure block
/// that loads a structure, whose command or structure a sandboxed plugin set
/// (`BaseCommandBlock::sandboxed`), only there when it is set.
pub const SANDBOXED: &str = "SoulshaleSandboxed";

/// Whether `data` is that of a command block, its minecart, a sign that runs commands or a
/// structure block that loads a structure, which may have command blocks.
fn has_command(data: &Compound) -> bool {
    data.get("Command")
        .and_then(Tag::as_str)
        .is_some_and(|command| !command.is_empty())
        || (data.get_bool_or("allow_op_features", false)
            && (data.get("front_text").is_some() || data.get("back_text").is_some()))
        || (data.get("mode").and_then(Tag::as_str) == Some("LOAD") && data.get("name").is_some())
}

/// Marks every command in `data`, which a sandboxed plugin wrote, at any depth (the block of a
/// falling block, the entity of a spawner, passengers). What only plugins read stays as it is.
pub fn mark_commands(data: &mut Compound) {
    if has_command(data) {
        data.insert(SANDBOXED, Tag::Byte(1));
    }
    for (key, value) in data.iter_mut() {
        if !matches!(
            key,
            names::data_component_type::CUSTOM_DATA
                | "custom_data"
                | "PublicBukkitValues"
                | "BukkitValues"
        ) {
            mark_commands_in(value);
        }
    }
}

/// [`mark_commands`] of a value.
pub fn mark_commands_in(tag: &mut Tag) {
    match tag {
        Tag::Compound(c) => mark_commands(c),
        Tag::List(l) => l.0.iter_mut().for_each(mark_commands_in),
        _ => {}
    }
}

/// [`mark_commands`] of the data in a stack's components: what an operator places from it later
/// runs its commands with the limits of the sandboxed plugin that made it.
pub fn mark_item(stack: &mut ItemStack) {
    use soulshale_item::item_nbt::{component_from_nbt, component_to_nbt};
    let Some(patch) = stack.patch() else {
        return;
    };
    let mut marked = Vec::new();
    for (id, wire) in &patch.added {
        if *id == soulshale_protocol::components::ids::CUSTOM_DATA {
            continue;
        }
        let Some(value) = component_to_nbt(*id, wire) else {
            continue;
        };
        let mut own = value.clone();
        mark_commands_in(&mut own);
        if own != value {
            marked.push((*id, component_from_nbt(*id, &own)));
        }
    }
    for (id, wire) in marked {
        match wire {
            Some(wire) => stack.set_component(id, wire),
            None => stack.remove_component(id),
        }
    }
}

/// `template` with its commands marked ([`mark_commands`]), for a placement a sandboxed plugin
/// asks for.
pub fn marked_template(template: &Arc<StructureTemplate>) -> Arc<StructureTemplate> {
    let mut own = StructureTemplate::clone(template);
    own.each_data_mut(mark_commands);
    Arc::new(own)
}

/// Whether the command of a block or entity with this data is marked ([`mark_commands`]).
pub fn is_marked(data: &Compound) -> bool {
    data.get_bool_or(SANDBOXED, false)
}

/// Sets the mark of a block or entity whose data changes from `old` to `new`: the command
/// belongs to whoever wrote it last, and one that stays the same stays whose it was.
pub fn mark_changed(old: &Compound, new: &mut Compound, sandboxed: bool) {
    let same = [
        "Command",
        "front_text",
        "back_text",
        "allow_op_features",
        "mode",
        "name",
    ]
    .iter()
    .all(|key| old.get(key) == new.get(key));
    let was = old.get_bool_or(SANDBOXED, false);
    if sandboxed {
        mark_commands(new);
    }
    let keep = if same { was } else { sandboxed };
    if !keep {
        new.remove(SANDBOXED);
    }
}
