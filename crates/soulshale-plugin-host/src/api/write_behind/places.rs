//! The slots queued writes change, by what they mean and not by how a call names them.
//!
//! A slot of a player has many names: `/item` calls the first hotbar slot `container.0`,
//! `hotbar.0` and, while it is selected, `weapon.mainhand`; holders number it 0 (`ENTITY`,
//! `PLAYER`), 36 (`OWN_MENU`) and by the open menu (`MENU`). A read by one name has to see a write
//! by another, and two waiting writes have to know that they change the same slot: a plugin that
//! empties a slot by one name and still finds the item by the other would hand it out twice.

use std::hash::{Hash, Hasher};

use soulshale_abi::entities::prop::PLAYER_SELECTED_SLOT;
use soulshale_abi::inventories::{Holder, holder};
use soulshale_abi::{self as abi, BlockPos, Uuid, WorldHandle, value_tag};

use super::{Aspect, Take};
use crate::api::{EntitiesRead, WorldRead};

/// `/item`'s number of the main hand, which is another slot of a player.
const MAIN_HAND: u32 = 98;
/// Its numbers of the off hand, the boots, the ender chest, the cursor and the crafting grid.
const OFF_HAND: u32 = 99;
const FEET: u32 = 100;
const ENDER_CHEST: u32 = 200;
const CURSOR: u32 = 499;
const CRAFTING: u32 = 500;

/// A holder of item slots as a key.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct HolderKey {
    kind: u32,
    entity: u128,
    pos: (i32, i32, i32),
    container: u64,
}

impl HolderKey {
    /// All slots of the player `entity`.
    pub(super) fn player(entity: Uuid) -> HolderKey {
        HolderKey {
            kind: holder::PLAYER,
            entity: entity.to_u128(),
            pos: (0, 0, 0),
            container: 0,
        }
    }

    /// The holder in the world `world`.
    fn holder(&self, world: WorldHandle) -> Holder {
        Holder {
            size: abi::size_of::<Holder>(),
            kind: self.kind,
            entity: Uuid::from_u128(self.entity),
            pos: BlockPos {
                x: self.pos.0,
                y: self.pos.1,
                z: self.pos.2,
            },
            world,
            container: self.container,
        }
    }

    /// The `/item` number of slot `slot` of an entity's or a player's own slots; `None` for any
    /// other slot.
    fn place(&self, slot: u32) -> Option<u32> {
        match (self.kind, slot) {
            (holder::ENTITY | holder::PLAYER, 0..36) => Some(slot),
            (holder::ENTITY | holder::PLAYER, 36..40) => Some(FEET + (slot - 36)),
            (holder::ENTITY | holder::PLAYER, 40) => Some(OFF_HAND),
            // The body and the saddle, which only `drop_slot` reaches.
            (holder::ENTITY, 41 | 42) => Some(105 + (slot - 41)),
            (holder::PLAYER, 41) => Some(CURSOR),
            (holder::PLAYER, 42..46) => Some(CRAFTING + (slot - 42)),
            (holder::PLAYER, 46..73) => Some(ENDER_CHEST + (slot - 46)),
            (holder::OWN_MENU, 1..5) => Some(CRAFTING + (slot - 1)),
            // From head to feet.
            (holder::OWN_MENU, 5..9) => Some(FEET + (8 - slot)),
            (holder::OWN_MENU, 9..36) => Some(slot),
            (holder::OWN_MENU, 36..45) => Some(slot - 36),
            (holder::OWN_MENU, 45) => Some(OFF_HAND),
            _ => None,
        }
    }
}

impl From<&Holder> for HolderKey {
    /// Only the fields the kind names count.
    fn from(h: &Holder) -> HolderKey {
        let block = matches!(h.kind, holder::BLOCK | holder::BLOCK_ENTITY);
        let container = h.kind == holder::CONTAINER;
        HolderKey {
            kind: h.kind,
            entity: if block || container {
                0
            } else {
                h.entity.to_u128()
            },
            pos: if block {
                (h.pos.x, h.pos.y, h.pos.z)
            } else {
                (0, 0, 0)
            },
            container: if container { h.container } else { 0 },
        }
    }
}

/// The `/item` number of the slot `name` (`SlotRanges`); `None` for no single slot.
fn number(name: &str) -> Option<u32> {
    Some(match name {
        "contents" => 0,
        "weapon" | "weapon.mainhand" => MAIN_HAND,
        "weapon.offhand" => OFF_HAND,
        "armor.feet" => FEET,
        "armor.legs" => 101,
        "armor.chest" => 102,
        "armor.head" => 103,
        "armor.body" => 105,
        "saddle" => 106,
        "horse.chest" | "player.cursor" => CURSOR,
        _ => {
            let (range, slot) = name.rsplit_once('.')?;
            let (first, count) = match range {
                "container" => (0, 54),
                "hotbar" => (0, 9),
                "inventory" => (9, 27),
                "enderchest" => (ENDER_CHEST, 27),
                "mob.inventory" => (300, 8),
                "horse" => (CRAFTING, 15),
                "player.crafting" => (CRAFTING, 4),
                _ => return None,
            };
            first + slot.parse::<u32>().ok().filter(|slot| *slot < count)?
        }
    })
}

/// The key under which an entity saves the stack of the equipment slot of this `/item` number.
fn equipment(place: u32) -> Option<&'static str> {
    Some(match place {
        MAIN_HAND => "mainhand",
        OFF_HAND => "offhand",
        FEET => "feet",
        101 => "legs",
        102 => "chest",
        103 => "head",
        105 => "body",
        106 => "saddle",
        _ => return None,
    })
}

/// How a call names a slot.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Name {
    /// A slot of an entity as `/item` names it.
    Item(u128, String),
    /// A numbered slot of a holder.
    Number(HolderKey, u32),
}

/// A slot: equal to every other name of it.
#[derive(Clone, Debug)]
pub struct Slot {
    /// The entity it is of and its `/item` number; `None` where only the name tells.
    place: Option<(u128, u32)>,
    name: Name,
}

impl PartialEq for Slot {
    fn eq(&self, other: &Slot) -> bool {
        match (self.place, other.place) {
            (None, None) => self.name == other.name,
            (a, b) => a == b,
        }
    }
}

impl Eq for Slot {}

impl Hash for Slot {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self.place {
            Some(place) => place.hash(state),
            None => self.name.hash(state),
        }
    }
}

impl Slot {
    /// The entity it is of; `None` for a slot of a block, a container or a menu's own.
    pub(super) fn owner(&self) -> Option<u128> {
        match (&self.place, &self.name) {
            (Some((entity, _)), _) | (None, Name::Item(entity, _)) => Some(*entity),
            (None, Name::Number(..)) => None,
        }
    }

    /// The key under which its entity saves its stack among its equipment.
    pub(super) fn equipment(&self) -> Option<&'static str> {
        equipment(self.place?.1)
    }

    /// It in the world `world`, named as the call that made it did: a write by the name of the
    /// main hand goes to the slot that is selected when it applies.
    pub(super) fn take(&self, world: WorldHandle) -> Take {
        match &self.name {
            Name::Item(entity, name) => Take::Slot(Uuid::from_u128(*entity), name.clone()),
            Name::Number(key, slot) => Take::Slots(key.holder(world), *slot, 1),
        }
    }

    /// Whether it is a slot of an open menu that is none of a player's own.
    pub(super) fn is_menus_own(&self) -> bool {
        self.place.is_none()
            && matches!(&self.name, Name::Number(key, _) if key.kind == holder::MENU)
    }
}

impl Aspect {
    /// The slot of `entity` that `/item` names `name`.
    pub fn named(entity: u128, name: &str) -> Aspect {
        Aspect::Slot(Slot {
            place: number(name).map(|number| (entity, number)),
            name: Name::Item(entity, name.to_owned()),
        })
    }

    /// The slot `slot` of a holder.
    pub fn numbered(holder: impl Into<HolderKey>, slot: u32) -> Aspect {
        let key = holder.into();
        Aspect::Slot(Slot {
            place: key.place(slot).map(|number| (key.entity, number)),
            name: Name::Number(key, slot),
        })
    }

    /// It with what only the world knows of a slot: the selected slot for the main hand of a
    /// player, and what a slot of an open menu shows.
    pub(crate) fn resolved(mut self, view: &dyn WorldRead) -> Aspect {
        if let Aspect::Slot(slot) = &mut self {
            if let Some((entity, MAIN_HAND)) = slot.place {
                if let Some(selected) = selected(view, Uuid::from_u128(entity)) {
                    slot.place = Some((entity, selected));
                }
            } else if let (None, Name::Number(key, i)) = (slot.place, &slot.name)
                && key.kind == holder::MENU
            {
                slot.place = view.menu_place(Uuid::from_u128(key.entity), *i);
            }
        }
        self
    }
}

/// The hotbar slot `player` holds, by a queued write or in the world; `None` for no player.
fn selected(view: &dyn WorldRead, player: Uuid) -> Option<u32> {
    let value = super::overlay::entity_prop(view, player, PLAYER_SELECTED_SLOT)
        .unwrap_or_else(|| EntitiesRead::get(view, player, PLAYER_SELECTED_SLOT))
        .ok()?;
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a float that is no slot is none after the cast either"
    )]
    let slot = match value.tag {
        value_tag::INT => value.i,
        value_tag::FLOAT => value.f as i64,
        _ => return None,
    };
    u32::try_from(slot).ok().filter(|slot| *slot < 9)
}
