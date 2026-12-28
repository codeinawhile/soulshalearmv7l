//! What a client receives when an entity of each type appears, against Vanilla: the spawn
//! packet, the entity data, attributes, equipment, passengers and lead of every type a command
//! can summon, with the type's defaults and with its synched values set to others (golden
//! `entity_appearance`, recorded from `ServerEntity.sendPairingData`), right after the summon
//! and a tick later.
//!
//! A missing entry shows wrong for every client: thrown potions looked like water while their
//! item was left out as if it were the default.
//!
//! Left out: the position, velocity and rotation after the tick (random AI), what
//! `finalizeSpawn` draws for a mob (random; the cases give NBT, which skips it), and the entries
//! of [`UNSET`]. New types and entries fail: the recorder stops at a type without cases, and
//! [`every_entry_is_covered`] at an entry no case sets.

#![allow(
    clippy::unwrap_used,
    reason = "tests may unwrap, index and do unchecked arithmetic on the values they build"
)]

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};
use soulshale_data::entity::EntityTypeId;
use soulshale_game::entities::Entities;
use soulshale_nbt::read::read_network;
use soulshale_nbt::{Budget, Tag};
use soulshale_protocol::codec::Reader;
use soulshale_protocol::packets::play::clientbound as cb;
use soulshale_protocol::{Decode, Encode, Packet};
use soulshale_test::entity_data::{skip_value, vanilla_layouts};
use soulshale_test::game_world::GameWorld;
use soulshale_test::golden;
use soulshale_test::scenario::{Scenario, to_hex};
use soulshale_test::world::ScenarioWorld;
use soulshale_world::entity::EntityId;
use soulshale_world::tracking::{Message, spawn_of};

/// The UUID of the entity a case looks at (`[I;1,2,3,4]`).
const LOOK: u128 = (1 << 96) | (2 << 64) | (3 << 32) | 4;

/// Synched entries no case can set to another value than the default: the entry, the types it
/// is unset for (none: every type), and why.
const UNSET: &[(&str, &[&str], &str)] = &[
    (
        "Entity.DATA_POSE",
        &[],
        "only a few types have a pose in their NBT",
    ),
    ("VehicleEntity.DATA_ID_HURT", &[], "a hit sets it"),
    ("VehicleEntity.DATA_ID_HURTDIR", &[], "a hit sets it"),
    ("VehicleEntity.DATA_ID_DAMAGE", &[], "a hit sets it"),
    (
        "AbstractBoat.DATA_ID_PADDLE_LEFT",
        &[],
        "a rowing player sets it",
    ),
    (
        "AbstractBoat.DATA_ID_PADDLE_RIGHT",
        &[],
        "a rowing player sets it",
    ),
    (
        "AbstractBoat.DATA_ID_BUBBLE_TIME",
        &[],
        "a bubble column sets it",
    ),
    (
        "LivingEntity.DATA_LIVING_ENTITY_FLAGS",
        &[],
        "using an item sets it",
    ),
    (
        "LivingEntity.DATA_EFFECT_AMBIENCE_ID",
        &[],
        "covered by the pig",
    ),
    ("LivingEntity.DATA_ARROW_COUNT_ID", &[], "a hit sets it"),
    ("LivingEntity.DATA_STINGER_COUNT_ID", &[], "a hit sets it"),
    (
        "LivingEntity.SLEEPING_POS_ID",
        &[],
        "covered by the villager",
    ),
    (
        "LivingEntity.DATA_EFFECT_PARTICLES",
        &["armor_stand"],
        "armor stands show no effects",
    ),
    (
        "AgeableMob.DATA_BABY_ID",
        &[
            "camel_husk",
            "frog",
            "magma_cube",
            "parrot",
            "slime",
            "wandering_trader",
            "zombie_nautilus",
        ],
        "has no babies",
    ),
    (
        "AgeableMob.AGE_LOCKED",
        &[
            "camel_husk",
            "frog",
            "magma_cube",
            "parrot",
            "slime",
            "wandering_trader",
            "zombie_nautilus",
        ],
        "has no babies",
    ),
    (
        "Allay.DATA_DANCING",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "Axolotl.DATA_PLAYING_DEAD",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "Blaze.DATA_FLAGS_ID",
        &[],
        "only a mob's own behaviour sets it",
    ),
    ("Camel.DASH", &[], "only a mob's own behaviour sets it"),
    ("Cat.IS_LYING", &[], "only a mob's own behaviour sets it"),
    (
        "Cat.RELAX_STATE_ONE",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "Spider.DATA_FLAGS_ID",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "CopperGolem.COPPER_GOLEM_STATE",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "Creaking.CAN_MOVE",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "Creaking.IS_ACTIVE",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "Creaking.IS_TEARING_DOWN",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "Guardian.DATA_ID_MOVING",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "Guardian.DATA_ID_ATTACK_TARGET",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "Enderman.DATA_STARED_AT",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "Raider.IS_CELEBRATING",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "SpellcasterIllager.DATA_SPELL_CASTING_ID",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "Frog.DATA_TONGUE_TARGET_ID",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "Ghast.DATA_IS_CHARGING",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "AbstractNautilus.DASH",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "Panda.UNHAPPY_COUNTER",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "Panda.SNEEZE_COUNTER",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "Panda.EAT_COUNTER",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "Panda.DATA_ID_FLAGS",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "Piglin.DATA_IS_CHARGING_CROSSBOW",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "Piglin.DATA_IS_DANCING",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "Pillager.IS_CHARGING_CROSSBOW",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "PolarBear.DATA_STANDING_ID",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "Sniffer.DATA_STATE",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "Sniffer.DATA_DROP_SEED_AT_TICK",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "Turtle.LAYING_EGG",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "Vex.DATA_FLAGS_ID",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "AbstractVillager.DATA_UNHAPPY_COUNTER",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "Warden.CLIENT_ANGER_LEVEL",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "Witch.DATA_USING_ITEM",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "WitherBoss.DATA_TARGET_A",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "WitherBoss.DATA_TARGET_B",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "WitherBoss.DATA_TARGET_C",
        &[],
        "only a mob's own behaviour sets it",
    ),
    (
        "Wolf.DATA_INTERESTED_ID",
        &[],
        "only a mob's own behaviour sets it",
    ),
    ("Zombie.DATA_SPECIAL_TYPE_ID", &[], "unused in Vanilla"),
    (
        "Zombie.DATA_DROWNED_CONVERSION_ID",
        &["drowned", "zombie_villager", "zombified_piglin"],
        "does not turn into a drowned",
    ),
    (
        "Zombie.DATA_FROSTBITE_CONVERSION_ID",
        &["frostbite", "zombie_villager", "zombified_piglin"],
        "does not turn into a frostbite",
    ),
    (
        "FallingBlockEntity.DATA_START_POS",
        &[],
        "only a block that starts to fall sets it",
    ),
    (
        "FireworkRocketEntity.DATA_ATTACHED_TO_TARGET",
        &[],
        "a gliding player's rocket sets it",
    ),
    (
        "HappyGhast.IS_LEASH_HOLDER",
        &[],
        "a lead held by it sets it",
    ),
    (
        "AbstractFish.FROM_BUCKET",
        &["tadpole"],
        "always false for tadpoles",
    ),
    (
        "ThrownTrident.ID_FOIL",
        &[],
        "only a throw sets it, not the item from NBT",
    ),
];

/// A difference to Vanilla that stays.
struct Known {
    /// The types it shows for (none: every type).
    types: &'static [&'static str],
    /// The Vanilla name of the synched entry, or the path of the value.
    path: &'static str,
    /// `now`, `later` or both (empty).
    when: &'static str,
    /// What the difference contains, as printed.
    what: &'static str,
    reason: &'static str,
}

/// The differences to Vanilla that stay.
const KNOWN: &[Known] = &[
    Known {
        types: &[],
        path: "Entity.DATA_AIR_SUPPLY_ID",
        when: "",
        what: "ours null",
        reason: "the client shows only its own player's air",
    },
    Known {
        types: &[],
        path: "Entity.DATA_SHARED_FLAGS_ID",
        when: "now",
        what: "ours \"0041\"",
        reason: "fire from `HasVisualFire` shows at once, in Vanilla after the first tick",
    },
    Known {
        types: &["armor_stand"],
        path: "Entity.DATA_SHARED_FLAGS_ID",
        when: "now",
        what: "ours \"0061\"",
        reason: "fire from `HasVisualFire` shows at once, in Vanilla after the first tick",
    },
    Known {
        types: &[
            "chest_minecart",
            "command_block_minecart",
            "end_crystal",
            "falling_block",
            "furnace_minecart",
            "hopper_minecart",
            "minecart",
            "spawner_minecart",
            "tnt",
            "tnt_minecart",
        ],
        path: "Entity.DATA_SHARED_FLAGS_ID",
        when: "later",
        what: "ours \"0041\"",
        reason: "fire from `HasVisualFire` shows, in Vanilla never: these do not run the base tick",
    },
    Known {
        types: &[],
        path: "LivingEntity.DATA_EFFECT_PARTICLES",
        when: "now",
        what: "Vanilla null",
        reason: "effects from NBT show their particles at once, in Vanilla after the first tick",
    },
    Known {
        types: &[],
        path: "LivingEntity.DATA_EFFECT_AMBIENCE_ID",
        when: "now",
        what: "Vanilla null",
        reason: "effects from NBT show their particles at once, in Vanilla after the first tick",
    },
    Known {
        types: &["furnace_minecart"],
        path: "MinecartFurnace.DATA_ID_FUEL",
        when: "now",
        what: "Vanilla null",
        reason: "fuel from NBT shows at once, in Vanilla after the first tick",
    },
    Known {
        types: &[
            "block_display",
            "item_display",
            "text_display",
            "cushion",
            "interaction",
            "item_frame",
            "glow_item_frame",
            "painting",
        ],
        path: "Entity.DATA_TICKS_FROZEN",
        when: "",
        what: "ours null",
        reason: "nothing on these shows the cold",
    },
    Known {
        types: &["fireball", "small_fireball"],
        path: "Entity.DATA_TICKS_FROZEN",
        when: "later",
        what: "Vanilla null",
        reason: "nothing on these shows the cold",
    },
    Known {
        types: &["camel", "camel_husk", "villager"],
        path: "Entity.DATA_POSE",
        when: "now",
        what: "ours null",
        reason: "sitting and sleeping from NBT show after the first tick",
    },
    Known {
        types: &["zombie_villager"],
        path: "ZombieVillager.DATA_VILLAGER_DATA",
        when: "",
        what: "ours \"12",
        reason: "a random profession",
    },
    Known {
        types: &["sniffer"],
        path: "Sniffer.DATA_STATE",
        when: "later",
        what: "Vanilla null",
        reason: "a random choice of the brain",
    },
    Known {
        types: &["trident"],
        path: "AbstractArrow.ID_FLAGS",
        when: "",
        what: "ours null",
        reason: "`crit` from NBT: no trident is thrown critical",
    },
    Known {
        types: &["trident"],
        path: "AbstractArrow.PIERCE_LEVEL",
        when: "",
        what: "ours null",
        reason: "`PierceLevel` from NBT: no trident pierces",
    },
    Known {
        types: &["leash_knot"],
        path: "data",
        when: "",
        what: "ours null",
        reason: "a knot keeps no entity data from NBT",
    },
    Known {
        types: &["lightning_bolt"],
        path: "data",
        when: "",
        what: "ours null",
        reason: "lightning keeps no entity data from NBT",
    },
    Known {
        types: &["lightning_bolt"],
        path: "add.rot",
        when: "now",
        what: "ours [0,0,0]",
        reason: "a bolt has no direction to see",
    },
    Known {
        types: &[
            "acacia_boat",
            "acacia_chest_boat",
            "birch_boat",
            "birch_chest_boat",
            "cherry_boat",
            "cherry_chest_boat",
            "dark_oak_boat",
            "dark_oak_chest_boat",
            "jungle_boat",
            "jungle_chest_boat",
            "mangrove_boat",
            "mangrove_chest_boat",
            "oak_boat",
            "oak_chest_boat",
            "pale_oak_boat",
            "pale_oak_chest_boat",
            "poplar_boat",
            "poplar_chest_boat",
            "spruce_boat",
            "spruce_chest_boat",
            "bamboo_raft",
            "bamboo_chest_raft",
            "painting",
        ],
        path: "add.rot",
        when: "now",
        what: ",0,0]",
        reason: "the pitch from NBT: these never have one in play",
    },
    Known {
        types: &["area_effect_cloud", "leash_knot"],
        path: "add.rot",
        when: "now",
        what: "ours [0,0,0]",
        reason: "the direction from NBT: these never have one in play",
    },
    Known {
        types: &["goat"],
        path: "add.rot",
        when: "now",
        what: "ours [32,21,32]",
        reason: "the head follows its limits from the first tick on",
    },
    Known {
        types: &[],
        path: "attributes.minecraft:armor",
        when: "later",
        what: "minecraft:armor.body",
        reason: "the client shows only its own player's armor",
    },
    Known {
        types: &[],
        path: "attributes.minecraft:armor_toughness",
        when: "later",
        what: "ours null",
        reason: "the client shows only its own player's armor",
    },
    Known {
        types: &[
            "drowned",
            "husk",
            "zombie",
            "zombie_villager",
            "zombified_piglin",
            "enderman",
            "frostbite",
            "piglin",
        ],
        path: "attributes",
        when: "now",
        what: "ours null",
        reason: "the type's own speed, which the client has already",
    },
    Known {
        types: &["wolf"],
        path: "attributes",
        when: "now",
        what: "ours null",
        reason: "the type's own health, which the client has already",
    },
    Known {
        types: &["wolf"],
        path: "attributes.minecraft:max_health",
        when: "later",
        what: "ours null",
        reason: "the type's own health, which the client has already",
    },
    Known {
        types: &[
            "drowned",
            "frostbite",
            "husk",
            "zombie",
            "zombie_villager",
            "zombified_piglin",
            "piglin",
        ],
        path: "attributes.minecraft:movement_speed",
        when: "",
        what: "minecraft:baby",
        reason: "the client does not move mobs by their speed",
    },
    Known {
        types: &["enderman"],
        path: "attributes.minecraft:movement_speed",
        when: "",
        what: "minecraft:attacking",
        reason: "the client does not move mobs by their speed",
    },
    Known {
        types: &["ravager"],
        path: "attributes.minecraft:movement_speed",
        when: "later",
        what: "Vanilla [0.39,",
        reason: "the client does not move mobs by their speed",
    },
    Known {
        types: &["strider"],
        path: "attributes.minecraft:movement_speed",
        when: "later",
        what: "minecraft:suffocating",
        reason: "the same speed, with the modifier already in the base",
    },
];

fn of_types(types: &[&str], kind: &str) -> bool {
    let name = kind.trim_start_matches("minecraft:");
    types.is_empty() || types.contains(&name)
}

fn golden_cases() -> (i64, Vec<Value>) {
    let golden = golden::data("entity_appearance").unwrap_or_else(|e| panic!("{e}"));
    (
        golden["game_time"].as_i64().unwrap(),
        golden["cases"].as_array().unwrap().clone(),
    )
}

fn kind_of(entities: &Entities, network_id: i32) -> String {
    let store = &entities.store;
    store
        .ids()
        .filter_map(|id| store.get(id))
        .find(|e| e.network_id().0 == network_id)
        .map_or_else(|| "?".to_owned(), |e| e.kind().name().to_owned())
}

/// The hex of an entry's value; a text component as sorted text: the order of its keys and
/// whether plain text is a string or `{text:...}` make no difference to the client.
fn value_text(serializer: &str, hex: &str) -> String {
    if !matches!(serializer, "component" | "optional_component") {
        return hex.to_owned();
    }
    // The serializer id, and whether there is a component.
    let head = if serializer == "component" { 2 } else { 4 };
    let bytes: Vec<u8> = (0..hex.len() / 2)
        .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
        .collect();
    let mut rest = &bytes[head / 2..];
    match read_network(&mut rest, &mut Budget::network()) {
        Ok(Some(tag)) => format!("{} {}", &hex[..head], component_text(&tag)),
        _ => hex.to_owned(),
    }
}

fn component_text(tag: &Tag) -> String {
    match tag {
        Tag::Compound(c) => {
            let mut parts: Vec<(String, String)> = c
                .iter()
                .map(|(k, v)| (k.to_owned(), component_text(v)))
                .collect();
            parts.sort();
            match &parts[..] {
                [(key, text)] if key == "text" => text.clone(),
                _ => format!("{parts:?}"),
            }
        }
        tag => format!("{tag:?}"),
    }
}

/// Entity data entries in comparable form ([`value_text`]).
fn normalise(appearance: &mut Value, kind: &str, names: &Value) {
    let Some(data) = appearance["data"].as_object_mut() else {
        return;
    };
    for entry in names["types"][kind].as_array().unwrap() {
        if let Some(value) = data.get_mut(&entry[0].to_string()) {
            *value = json!(value_text(
                entry[1].as_str().unwrap(),
                value.as_str().unwrap()
            ));
        }
    }
}

fn float(r: &mut Reader<'_>) -> f64 {
    f64::from_be_bytes(r.take(8).unwrap().try_into().unwrap())
}

fn attributes(r: &mut Reader<'_>) -> Value {
    let mut out = Map::new();
    r.varint().unwrap();
    for _ in 0..r.varint().unwrap() {
        let id = u16::try_from(r.varint().unwrap()).unwrap();
        let name = soulshale_data::registry::ATTRIBUTE.name(id).unwrap();
        let base = float(r);
        let mut modifiers = Vec::new();
        for _ in 0..r.varint().unwrap() {
            let id = r.string(32767).unwrap().to_owned();
            let amount = float(r);
            let operation = r.u8().unwrap();
            modifiers.push(json!(format!("{id} {operation} {amount:?}")));
        }
        modifiers.sort_by_key(ToString::to_string);
        modifiers.insert(0, json!(base));
        out.insert(name.to_owned(), Value::Array(modifiers));
    }
    Value::Object(out)
}

/// The pairing packets of `id` in the golden's form.
fn appearance(entities: &Entities, id: EntityId, moves: bool, serializers: &[String]) -> Value {
    let entity = entities.store.get(id).unwrap();
    if entity.kind().info().tracking_range == 0 {
        return Value::Null;
    }
    let message = Message::unaddressed(id, entity.network_id(), spawn_of(&entity));
    let packets = soulshale_game::player::encode_update(&message, entities).unwrap();
    let mut out = Map::new();
    for packet in packets {
        let bytes = packet.body();
        let mut r = Reader::new(bytes);
        match r.varint().unwrap() {
            cb::BundleDelimiter::ID => {}
            cb::AddEntity::ID => {
                let p = cb::AddEntity::decode(&mut r).unwrap();
                let kind = EntityTypeId(u16::try_from(p.entity_type).unwrap());
                let mut add = json!({"type": kind.name(), "data": p.data});
                if moves {
                    let mut velocity = Vec::new();
                    p.movement.encode(&mut velocity);
                    add["pos"] = json!([p.position.x, p.position.y, p.position.z]);
                    add["velocity"] = json!(to_hex(&velocity));
                    add["rot"] = json!([p.y_rot, p.x_rot, p.y_head_rot]);
                }
                out.insert("add".to_owned(), add);
            }
            cb::SetEntityData::ID => {
                r.varint().unwrap();
                let mut data = Map::new();
                loop {
                    let index = r.u8().unwrap();
                    if index == 0xFF {
                        break;
                    }
                    let start = r.rest();
                    let serializer = usize::try_from(r.varint().unwrap()).unwrap();
                    skip_value(&mut r, &serializers[serializer]).unwrap();
                    let value = &start[..start.len() - r.remaining()];
                    data.insert(index.to_string(), json!(to_hex(value)));
                }
                out.insert("data".to_owned(), Value::Object(data));
            }
            cb::UpdateAttributes::ID => {
                out.insert("attributes".to_owned(), attributes(&mut r));
            }
            cb::SetEquipment::ID => {
                r.varint().unwrap();
                let mut slots = Map::new();
                loop {
                    let slot = r.u8().unwrap();
                    let start = r.rest();
                    soulshale_protocol::item::ItemStack::decode_plain(&mut r).unwrap();
                    let item = &start[..start.len() - r.remaining()];
                    slots.insert((slot & 0x7F).to_string(), json!(to_hex(item)));
                    if slot & 0x80 == 0 {
                        break;
                    }
                }
                out.insert("equipment".to_owned(), Value::Object(slots));
            }
            cb::SetPassengers::ID => {
                let p = cb::SetPassengers::decode(&mut r).unwrap();
                let types: Vec<String> = std::iter::once(p.vehicle)
                    .chain(p.passengers.0)
                    .map(|id| kind_of(entities, id))
                    .collect();
                out.entry("passengers")
                    .or_insert_with(|| json!([]))
                    .as_array_mut()
                    .unwrap()
                    .push(json!(types));
            }
            cb::SetEntityLink::ID => {
                let p = cb::SetEntityLink::decode(&mut r).unwrap();
                let link = [p.source_id, p.dest_id].map(|id| kind_of(entities, id));
                out.insert("link".to_owned(), json!(link));
            }
            id => panic!("unknown pairing packet {id}"),
        }
    }
    Value::Object(out)
}

/// The leaves in which the two differ, as `path`, Vanilla's value and ours.
fn differences(path: &str, vanilla: &Value, ours: &Value, out: &mut Vec<(String, String)>) {
    if vanilla == ours {
        return;
    }
    if let (Value::Object(a), Value::Object(b)) = (vanilla, ours) {
        let keys: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
        for key in keys {
            let path = if path.is_empty() {
                key.clone()
            } else {
                format!("{path}.{key}")
            };
            let of = |m: &Map<String, Value>| m.get(key).cloned().unwrap_or(Value::Null);
            differences(&path, &of(a), &of(b), out);
        }
        return;
    }
    out.push((path.to_owned(), format!("Vanilla {vanilla}, ours {ours}")));
}

/// The Vanilla name of the entry `data.<index>`; any other path as it is.
fn named(path: &str, kind: &str, names: &Value) -> String {
    let entry = path
        .rsplit_once("data.")
        .and_then(|(_, index)| index.parse::<u64>().ok())
        .and_then(|index| {
            let entries = names["types"][kind].as_array()?;
            let entry = entries.iter().find(|e| e[0].as_u64() == Some(index))?;
            entry[2].as_str()
        });
    entry.unwrap_or(path).to_owned()
}

fn vanilla_names() -> Value {
    let path = std::path::Path::new(soulshale_data::VANILLA_DATA_DIR).join("entity_data.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn clear(world: &mut GameWorld) {
    let level = world.level();
    let ids: Vec<_> = level.entities.store.ids().collect();
    for id in ids {
        level.entities.despawn(id);
    }
    world.step();
}

#[test]
fn every_entity_type_appears_as_in_vanilla() {
    let (game_time, cases) = golden_cases();
    let (_, serializers) = vanilla_layouts();
    let names = vanilla_names();
    let scenario = Scenario::parse(
        "entity_appearance",
        r#"{"region": [[0, -61, 0], [15, -40, 15]], "ticks": 1, "time": 18000}"#,
    )
    .unwrap();
    let mut world = GameWorld::new(&scenario.world).unwrap();
    let mut problems = Vec::new();
    let mut known = vec![false; KNOWN.len()];
    for case in &cases {
        let kind = case["type"].as_str().unwrap();
        let title = format!("{kind} [{}]", case["case"].as_str().unwrap());
        world.level().set_game_time(game_time);
        let failed = case["commands"].as_array().unwrap().iter().find_map(|c| {
            let line = c.as_str().unwrap();
            world.command(line).err().map(|e| format!("{line}: {e}"))
        });
        if let Some(e) = failed {
            problems.push(format!("{title}: {e}"));
            clear(&mut world);
            continue;
        }
        for (when, moves) in [("now", true), ("later", false)] {
            if !moves {
                world.step();
            }
            let entities = &world.level().entities;
            let mut ours = entities
                .store
                .by_uuid(LOOK)
                // Lightning keeps no UUID.
                .or_else(|| {
                    let mut ids = entities.store.ids();
                    ids.find(|id| {
                        let e = entities.store.get(*id);
                        kind.ends_with("lightning_bolt")
                            && e.is_some_and(|e| e.kind().name() == kind)
                    })
                })
                .map_or(Value::Null, |id| {
                    appearance(entities, id, moves, &serializers)
                });
            // The owner by its type, where Vanilla's data field is one.
            if case[when]["add"]["data"].is_string()
                && let Some(id) = ours["add"]["data"].as_i64()
            {
                ours["add"]["data"] = json!(kind_of(entities, i32::try_from(id).unwrap()));
            }
            let mut found = Vec::new();
            let mut vanilla = case[when].clone();
            normalise(&mut vanilla, kind, &names);
            normalise(&mut ours, kind, &names);
            differences("", &vanilla, &ours, &mut found);
            for (path, what) in found {
                let path = named(&path, kind, &names);
                let listed = KNOWN.iter().position(|k| {
                    of_types(k.types, kind)
                        && k.path == path
                        && (k.when.is_empty() || k.when == when)
                        && what.contains(k.what)
                });
                if let Some(i) = listed {
                    known[i] = true;
                } else {
                    problems.push(format!("{title} {when}: {path}: {what}"));
                }
            }
        }
        clear(&mut world);
    }
    for (used, k) in known.iter().zip(KNOWN) {
        if !used {
            problems.push(format!(
                "{:?} {} is as in Vanilla now: remove it from KNOWN ({})",
                k.types, k.path, k.reason
            ));
        }
    }
    assert!(
        problems.is_empty(),
        "{} differences in {} cases:\n{}",
        problems.len(),
        cases.len(),
        problems.join("\n")
    );
}

/// Every summonable type has its cases, and every synched entry of it is sent with another
/// value than the default in one of them.
#[test]
fn every_entry_is_covered() {
    let (_, cases) = golden_cases();
    let names = vanilla_names();
    let mut problems = Vec::new();
    let mut unset = vec![true; UNSET.len()];
    for info in &soulshale_data::entity::ENTITY_TYPES {
        if !info.summonable {
            continue;
        }
        let of_type: Vec<&Value> = cases.iter().filter(|c| c["type"] == info.name).collect();
        if of_type.len() < 2 {
            problems.push(format!("{}: no cases", info.name));
            continue;
        }
        if info.tracking_range == 0 {
            continue;
        }
        for entry in names["types"][info.name].as_array().unwrap() {
            let index = entry[0].to_string();
            let name = entry[2].as_str().unwrap();
            let set = of_type.iter().any(|c| {
                ["now", "later"]
                    .iter()
                    .any(|when| !c[when]["data"][&index].is_null())
            });
            if !set {
                let listed = UNSET
                    .iter()
                    .position(|(n, types, _)| *n == name && of_types(types, info.name));
                if let Some(i) = listed {
                    unset[i] = false;
                } else {
                    problems.push(format!("{}: no case sets {index} ({name})", info.name));
                }
            }
        }
    }
    for (_, (name, types, _)) in unset.iter().zip(UNSET).filter(|(unused, _)| **unused) {
        problems.push(format!("{name} {types:?} is covered: remove it from UNSET"));
    }
    assert!(
        problems.is_empty(),
        "{} entries without a case (cases: EntityAppearanceGoldens.java):\n{}",
        problems.len(),
        problems.join("\n")
    );
}
