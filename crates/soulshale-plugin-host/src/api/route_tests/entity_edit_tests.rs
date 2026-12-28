//! What a plugin reads of an entity right after it wrote to it, while the writes still wait: its
//! name, data, attributes, modifiers, effects and the keys of its persistent data.

use soulshale_abi::entities::{
    ActiveEffect, AttributeModifier, AttributeValue, EffectSpec, attribute_op, effect_flag, prop,
};
use soulshale_abi::{Key, Str, Uuid};
use soulshale_nbt::{Compound, Tag};

use super::*;
use crate::api::write_behind::{Aspect, Seen, edits, keep::Keep, overlay};
use crate::api::{EntitiesRead, keys};

const MOB: Uuid = Uuid::from_u128(7);

/// A set flag.
const FLAG: abi::Value = abi::Value {
    tag: abi::value_tag::BOOL,
    i: 1,
    f: 0.0,
    v: abi::Vec3 {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    },
    uuid: Uuid::NIL,
    key: abi::key::NONE,
    text: abi::Str {
        ptr: std::ptr::null(),
        len: 0,
    },
};

/// The data of every stack of the test server.
pub(super) fn helmet() -> Vec<u8> {
    let mut out = Vec::new();
    let stack = Compound::new().with("id", "minecraft:iron_helmet");
    soulshale_nbt::write::write_named("", &stack, &mut out).expect("NBT");
    out
}

/// A view that has a mob named "Old", of 20 health, with a modifier `t:old` of 1, Speed II with
/// an endless Speed I hidden behind it and the data `t:kept` and `t:gone`, and makes no write.
struct Mob<'a>(&'a WriteBehind);

impl Owned for Mob<'_> {
    fn handle(&self) -> WorldHandle {
        WORLD
    }

    fn owns(&self, subject: &Subject) -> bool {
        matches!(subject, Subject::Entity(e) if e.to_u128() == MOB.to_u128())
    }

    fn write_behind(&self) -> Option<&WriteBehind> {
        Some(self.0)
    }
}

impl EntitiesRead for Mob<'_> {
    fn get(&self, _: Uuid, p: u32) -> Result<abi::Value> {
        Ok(match p {
            prop::ANGER_END | prop::PLAYER_SELECTED_SLOT => abi::Value {
                tag: abi::value_tag::INT,
                ..FLAG
            },
            _ => FLAG,
        })
    }

    fn get_many(&self, e: Uuid, props: &[u32], out: &mut [abi::Value]) -> Result<()> {
        for (&p, value) in props.iter().zip(out) {
            *value = self.get(e, p)?;
        }
        Ok(())
    }

    fn name(&self, _: Uuid) -> Result<String> {
        Ok("\"Old\"".to_owned())
    }

    fn nbt_bytes(&self, _: Uuid) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let data = Compound::new()
            .with("CustomName", "Old")
            .with("Health", 20.0f32);
        soulshale_nbt::write::write_named("", &data, &mut out).expect("NBT");
        Ok(out)
    }

    fn attribute(&self, _: Uuid, _: Key) -> Result<AttributeValue> {
        Ok(AttributeValue {
            base: 20.0,
            value: 21.0,
        })
    }

    fn modifiers(&self, _: Uuid, _: Key, out: &mut dyn FnMut(&AttributeModifier)) -> Result<()> {
        out(&modifier("t:old", 1.0));
        Ok(())
    }

    fn effects(&self, _: Uuid, out: &mut dyn FnMut(&ActiveEffect)) -> Result<()> {
        speed().iter().for_each(out);
        Ok(())
    }

    fn data(&self, _: Uuid, _: &str, out: &mut dyn FnMut(&abi::DataValue)) -> Result<()> {
        out(&abi::DataValue {
            kind: abi::data_type::BYTE,
            bytes: abi::Bytes::new(&[1]),
        });
        Ok(())
    }

    fn data_keys(&self, _: Uuid, out: &mut dyn FnMut(&Str)) -> Result<()> {
        out(&Str::new("t:kept"));
        out(&Str::new("t:gone"));
        Ok(())
    }
}

no_functions_but_entity_reads!(Mob<'_>);

fn modifier(id: &str, amount: f64) -> AttributeModifier {
    AttributeModifier {
        id: Str::new(id),
        amount,
        operation: attribute_op::ADD_VALUE,
    }
}

fn effect(name: &str, duration: i32, amplifier: i32, flags: u32, hidden: u32) -> ActiveEffect {
    ActiveEffect {
        size: abi::size_of::<ActiveEffect>(),
        effect: keys::intern(name).expect("key"),
        duration_ticks: duration,
        amplifier,
        flags,
        hidden,
    }
}

fn speed() -> [ActiveEffect; 2] {
    let hide = effect_flag::HIDE_PARTICLES | effect_flag::HIDE_ICON;
    [
        effect("minecraft:speed", 100, 1, effect_flag::AMBIENT, 0),
        effect("minecraft:speed", -1, 0, hide, 1),
    ]
}

/// Runs `body` on the mob as a plugin's call.
fn in_a_call(body: impl Fn(&Mob<'_>)) {
    let (_host, plugin, _server) = host_with(Server::default());
    let behind = WriteBehind::new(Arc::new(AtomicBool::new(false)));
    crate::context::calling_from_thread(&plugin, |_| body(&Mob(&behind)));
}

fn wait(mob: &Mob<'_>, seen: Vec<(Aspect, Seen)>) -> Result<()> {
    let write: QueuedWrite = Box::new(|_| Ok(()));
    mob.0
        .queue(mob, Subject::Entity(MOB), "", (None, seen, write))
}

fn data(mob: &Mob<'_>) -> Compound {
    let bytes = edits::entity_nbt_bytes(mob, MOB)
        .expect("changed")
        .expect("NBT");
    let mut budget = soulshale_nbt::Budget::input(bytes.len());
    soulshale_nbt::read::read_named(&mut bytes.as_slice(), &mut budget).expect("NBT")
}

#[test]
fn a_name_and_data_read_back_before_they_apply() {
    in_a_call(|mob| {
        assert!(edits::entity_name(mob, MOB).is_none(), "nothing waits");
        wait(mob, edits::seen_of_name(MOB, &crate::Text::Plain("New"))).expect("queued");
        assert_eq!(
            edits::entity_name(mob, MOB).and_then(Result::ok).as_deref(),
            Some("\"New\"")
        );
        let health = abi::Value {
            tag: abi::value_tag::FLOAT,
            i: 0,
            f: 5.0,
            v: abi::Vec3 {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
            uuid: Uuid::NIL,
            key: abi::key::NONE,
            text: Str::new(""),
        };
        wait(mob, overlay::seen_of_set(MOB, prop::HEALTH, &health)).expect("queued");
        let tags = edits::seen_of_merge(MOB, "{Tags:[\"a\"]}").expect("SNBT");
        wait(mob, tags).expect("queued");
        // A plugin that writes back what it reads now keeps all three.
        let read = data(mob);
        assert_eq!(read.get("CustomName").and_then(Tag::as_str), Some("New"));
        assert_eq!(read.get("Health"), Some(&Tag::Float(5.0)));
        assert!(matches!(read.get("Tags"), Some(Tag::List(l)) if l.0.len() == 1));
        wait(mob, edits::seen_of_name(MOB, &crate::Text::Plain(""))).expect("queued");
        let none = edits::entity_name(mob, MOB).expect("changed");
        assert!(!none.expect_err("no name").may_lack_subject());
        assert!(data(mob).get("CustomName").is_none());
    });
}

#[test]
fn equipment_shows_in_the_data_before_it_applies() {
    in_a_call(|mob| {
        let args = CallArgs::new(Arc::new(Server::default()));
        let set = |slot: &str, stack: abi::ItemStack| {
            let stack = args.stack(stack).expect("a stack");
            let aspect = Aspect::named(MOB.to_u128(), slot);
            wait(mob, vec![(aspect, Seen::Stack(stack))]).expect("queued");
        };
        set("armor.head", 5);
        let read = data(mob);
        let Some(Tag::Compound(equipment)) = read.get("equipment") else {
            panic!("no equipment: {read:?}");
        };
        let head = equipment.get("head").and_then(Tag::as_compound);
        let id = head.and_then(|h| h.get("id")).and_then(Tag::as_str);
        assert_eq!(id, Some("minecraft:iron_helmet"));
        set("armor.head", abi::item_stack::EMPTY);
        assert!(data(mob).get("equipment").is_none());
    });
}

#[test]
fn attributes_read_back_and_a_modifier_is_added_once() {
    in_a_call(|mob| {
        let args = CallArgs::new(Arc::new(Server::default()));
        let health = keys::intern("minecraft:max_health").expect("key");
        let add = |id: &str| {
            let seen = edits::seen_of_modifier(MOB, health, &modifier(id, 4.0), &args);
            wait(mob, seen.expect("a modifier")).map_err(|e| e.code)
        };
        wait(
            mob,
            edits::seen_of_edit(MOB, edits::EntityEdit::Base(health, 30.0)),
        )
        .expect("queued");
        assert_eq!(add("t:new"), Ok(()));
        let read = || {
            let read = edits::entity_attribute(mob, MOB, health);
            let read = read.expect("changed").expect("attribute");
            (read.base, read.value)
        };
        assert_eq!(read(), (30.0, 35.0));
        for id in ["t:new", "t:old"] {
            assert_eq!(add(id), Err(status::INVALID_ARGUMENT), "{id}");
        }
        let gone = edits::seen_of_removed_modifier(MOB, health, "t:old").expect("an id");
        wait(mob, gone).expect("queued");
        assert_eq!(read(), (30.0, 34.0));
        assert_eq!(add("t:old"), Ok(()));
    });
}

#[test]
fn effects_read_back_before_they_apply() {
    in_a_call(|mob| {
        let read = || {
            let mut found = Vec::new();
            edits::entity_effects(mob, MOB, &mut |e| found.push(format!("{e:?}")))
                .map(|read| read.map(|()| found).expect("effects"))
        };
        let shown = |all: &[ActiveEffect]| Some(all.iter().map(|e| format!("{e:?}")).collect());
        let edit = |edit| wait(mob, edits::seen_of_edit(MOB, edit)).expect("queued");
        edit(edits::EntityEdit::Name(None));
        assert_eq!(read(), None, "no queued write changes the effects");
        let luck = effect("minecraft:luck", 40, 200, effect_flag::HIDE_ICON, 0);
        edit(edits::EntityEdit::AddEffect(EffectSpec {
            size: abi::size_of::<EffectSpec>(),
            effect: luck.effect,
            duration_ticks: luck.duration_ticks,
            amplifier: luck.amplifier,
            flags: luck.flags,
        }));
        let [active, hidden] = speed();
        assert_eq!(read(), shown(&[active, hidden, luck]));
        edit(edits::EntityEdit::RemoveEffect(active.effect));
        assert_eq!(read(), shown(&[luck]));
        edit(edits::EntityEdit::RemoveEffect(abi::key::NONE));
        assert_eq!(read(), shown(&[]));
    });
}

#[test]
fn removed_and_added_data_keys_are_listed_at_once() {
    in_a_call(|mob| {
        let aspect = |key: &str| Aspect::Data(MOB.to_u128(), key.to_owned());
        wait(mob, vec![(aspect("t:gone"), Seen::Data(None))]).expect("queued");
        let mut listed = Vec::new();
        overlay::data_keys(
            mob,
            Subject::Entity(MOB),
            &mut |out| EntitiesRead::data_keys(mob, MOB, out),
            &mut |key| {
                // SAFETY: lent for the call.
                listed.push(unsafe { api::record_str(*key) }.expect("key").to_owned());
            },
        )
        .expect("keys");
        assert_eq!(listed, ["t:kept"]);
        let gone = overlay::data(mob, Subject::Entity(MOB), &aspect("t:gone"), &mut |_| {});
        assert!(!gone.expect("changed").expect_err("gone").may_lack_subject());
    });
}

/// The sink of a read is the plugin's code: it may call the server again, also write to the world
/// whose queued write it is handed.
#[test]
fn a_sink_of_queued_data_may_call_the_server() {
    in_a_call(|mob| {
        let args = CallArgs::new(Arc::new(Server::default()));
        let aspect = |key: &str| Aspect::Data(MOB.to_u128(), key.to_owned());
        let value = abi::DataValue {
            kind: abi::data_type::BYTE,
            bytes: abi::Bytes::new(&[5]),
        };
        let kept = || Seen::Data(Some(Keep::keep(&value, &args).expect("kept")));
        wait(mob, vec![(aspect("t:new"), kept())]).expect("queued");
        let mut handed = 0;
        overlay::data(mob, Subject::Entity(MOB), &aspect("t:new"), &mut |_| {
            // Checked first: a write under the queue's lock would hang the test.
            assert_eq!(crate::lockcheck::held(), Vec::<&str>::new());
            wait(mob, vec![(aspect("t:more"), kept())]).expect("queued");
            handed += 1;
        })
        .expect("changed")
        .expect("data");
        assert_eq!(handed, 1);
        assert!(mob.0.seen(&aspect("t:more"), |_| ()).is_some());
    });
}

/// Through the interface's table, as a plugin calls it.
#[test]
#[allow(clippy::cast_possible_truncation, reason = "the value is 1")]
fn plugins_built_before_get_later_tags_as_floats() {
    use abi::entities::Entities;
    use abi::value_tag::{BOOL, FLOAT, INT};

    const PROPS: [u32; 3] = [prop::TAMED, prop::SILENT, prop::ANGER_END];
    let since = crate::api::flag_tags::SINCE;
    let host = PluginHost::empty();
    for (minor, tamed, anger) in [
        (0, FLOAT, FLOAT),
        (since - 1, FLOAT, FLOAT),
        (since, BOOL, INT),
    ] {
        let plugin = plugin_named(&host, "flags", None);
        let found = crate::api::root::find(&plugin, Entities::NAME, 1, minor);
        let (_, table) = found.expect("the interface");
        // SAFETY: the host's own table of that name, which lives as long as the process.
        let table = unsafe { &*table.cast::<Entities>() };
        let behind = WriteBehind::new(Arc::new(AtomicBool::new(false)));
        let mut mob = Mob(&behind);
        let mut ctx = CallCtx::new(Some(&mut mob), &plugin);
        let raw = ctx.as_raw();
        let mut many = [abi::Value { tag: 99, ..FLAG }; 3];
        let props = abi::Items {
            ptr: PROPS.as_ptr(),
            len: 3,
        };
        let out = abi::ItemsMut {
            ptr: many.as_mut_ptr(),
            len: 3,
        };
        // SAFETY: a live context, and as many values as properties.
        let status = unsafe { (table.get_many)(raw, MOB, props, out) };
        assert_eq!(status, status::OK);
        let single = PROPS.map(|p| {
            let mut one = abi::Value { tag: 99, ..FLAG };
            // SAFETY: a live context and a value to write.
            let status = unsafe { (table.get)(raw, MOB, p, &raw mut one) };
            assert_eq!(status, status::OK);
            one
        });
        for values in [many, single] {
            assert_eq!(values.map(|v| v.tag), [tamed, BOOL, anger], "1.{minor}");
            for v in values {
                let is = if v.tag == FLOAT { v.f as i64 } else { v.i };
                assert_eq!(is, 1, "1.{minor}");
            }
        }
    }
}

/// Every name of a slot of a player reads what waits under any other of its names, so no reader
/// finds an item a plugin already took. Of a player's selected slot (1) and its main hand too.
#[test]
fn a_waiting_slot_reads_the_same_by_all_its_names() {
    use soulshale_abi::BlockPos;
    use soulshale_abi::inventories::{Holder, SlotContent, holder};

    const OLD: abi::ItemStack = 9;
    let holder = |kind| Holder {
        size: abi::size_of::<Holder>(),
        kind,
        entity: MOB,
        pos: BlockPos { x: 0, y: 0, z: 0 },
        world: WORLD,
        container: 0,
    };
    let names = [
        ("enderchest.3", vec![(holder::PLAYER, 49)]),
        ("player.cursor", vec![(holder::PLAYER, 41)]),
        (
            "player.crafting.2",
            vec![(holder::PLAYER, 44), (holder::OWN_MENU, 3)],
        ),
        (
            "armor.head",
            vec![
                (holder::PLAYER, 39),
                (holder::ENTITY, 39),
                (holder::OWN_MENU, 5),
            ],
        ),
        (
            "weapon.mainhand",
            vec![
                (holder::PLAYER, 1),
                (holder::ENTITY, 1),
                (holder::OWN_MENU, 37),
            ],
        ),
        (
            "inventory.0",
            vec![
                (holder::PLAYER, 9),
                (holder::ENTITY, 9),
                (holder::OWN_MENU, 9),
            ],
        ),
    ];
    for (name, numbers) in names {
        for by_name in [true, false] {
            in_a_call(|mob| {
                let args = CallArgs::new(Arc::new(Server::default()));
                let (kind, slot) = numbers[0];
                let aspect = if by_name {
                    Aspect::named(MOB.to_u128(), name)
                } else {
                    Aspect::numbered(&holder(kind), slot)
                };
                let empty = args.stack(abi::item_stack::EMPTY).expect("a stack");
                wait(mob, vec![(aspect, Seen::Content(0, 0, empty))]).expect("queued");
                let named = overlay::slot(mob, MOB, name).expect("changed");
                assert_eq!(named.ok(), Some(abi::item_stack::EMPTY), "{name}");
                for &(kind, slot) in &numbers {
                    let holder = holder(kind);
                    // The slot before it, itself and the one after it.
                    let mut stacks = [OLD; 3];
                    overlay::patch_slots(mob, &holder, slot - 1, &mut stacks).expect("slots");
                    let only = [OLD, abi::item_stack::EMPTY, OLD];
                    assert_eq!(stacks, only, "{name} as {kind}/{slot}");
                    let mut contents = [SlotContent {
                        item: 1,
                        count: 2,
                        stack: OLD,
                    }; 3];
                    overlay::patch_contents(mob, &holder, slot - 1, &mut contents)
                        .expect("contents");
                    let read = contents.map(|c| (c.item, c.count, c.stack));
                    let old = (1, 2, OLD);
                    let only = [old, (0, 0, abi::item_stack::EMPTY), old];
                    assert_eq!(read, only, "{name} as {kind}/{slot}");
                }
                assert_eq!(overlay::cursor(mob, MOB).is_some(), name == "player.cursor");
            });
        }
    }
}
