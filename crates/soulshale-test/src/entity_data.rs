//! The synched entity data of `set_entity_data`: Vanilla's layout per entity type, and reading
//! the values by it.

#![allow(
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    reason = "test support: the extracted data is there"
)]

use std::collections::BTreeMap;

use soulshale_protocol::codec::Reader;

/// Per entity type: index -> serializer name; and the serializer names by id.
pub type Layouts = (BTreeMap<String, BTreeMap<u8, String>>, Vec<String>);

/// Vanilla's synched entries of every entity type (`entity_data.json` of the extracted data).
pub fn vanilla_layouts() -> Layouts {
    let path = std::path::Path::new(soulshale_data::VANILLA_DATA_DIR).join("entity_data.json");
    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let serializers = json["serializers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().to_owned())
        .collect();
    let types = json["types"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, items)| {
            let items = items
                .as_array()
                .unwrap()
                .iter()
                .map(|i| {
                    (
                        u8::try_from(i[0].as_u64().unwrap()).unwrap(),
                        i[1].as_str().unwrap().to_owned(),
                    )
                })
                .collect();
            (name.clone(), items)
        })
        .collect();
    (types, serializers)
}

/// Skips one particle (`ParticleTypes.STREAM_CODEC`) of the types entities send.
fn skip_particle(r: &mut Reader<'_>) -> Result<(), String> {
    let id = r.varint().map_err(|e| e.to_string())?;
    let name = soulshale_data::registry::PARTICLE_TYPE
        .name(u16::try_from(id).map_err(|e| e.to_string())?)
        .ok_or("unknown particle")?;
    if name == "minecraft:block" {
        // `BlockParticleOption`: the block state.
        r.varint().map_err(|e| e.to_string())?;
        return Ok(());
    }
    let len = match name {
        // `ColorParticleOption`: an ARGB int; `PowerParticleOption`: a float.
        "minecraft:entity_effect" | "minecraft:dragon_breath" => 4,
        _ => return Err(format!("cannot measure particle {name}")),
    };
    r.skip(len).map_err(|e| e.to_string())
}

/// Skips one value of `serializer`.
pub fn skip_value(r: &mut Reader<'_>, serializer: &str) -> Result<(), String> {
    let e = |e: soulshale_protocol::Error| e.to_string();
    let fixed = match serializer {
        "byte" | "boolean" => 1,
        "float" => 4,
        "block_pos" => 8,
        "rotations" | "vector3" => 12,
        "quaternion" => 16,
        "int"
        | "direction"
        | "block_state"
        | "optional_block_state"
        | "optional_unsigned_int"
        | "pose"
        | "cat_variant"
        | "cat_sound_variant"
        | "cow_variant"
        | "cow_sound_variant"
        | "wolf_variant"
        | "wolf_sound_variant"
        | "frog_variant"
        | "pig_variant"
        | "pig_sound_variant"
        | "chicken_variant"
        | "chicken_sound_variant"
        | "zombie_nautilus_variant"
        | "sniffer_state"
        | "armadillo_state"
        | "copper_golem_state"
        | "weathering_copper_state"
        | "humanoid_arm"
        | "dye_color" => {
            r.varint().map_err(e)?;
            0
        }
        "painting_variant" => {
            // `holder`: 0 is an inline variant, else the registry id + 1.
            if r.varint().map_err(e)? == 0 {
                return Err("inline painting variant".into());
            }
            0
        }
        "long" => {
            r.varlong().map_err(e)?;
            0
        }
        "villager_data" => {
            for _ in 0..3 {
                r.varint().map_err(e)?;
            }
            0
        }
        "string" => {
            let n = r.varint().map_err(e)?;
            usize::try_from(n).map_err(|e| e.to_string())?
        }
        "component" | "optional_component" => {
            if serializer == "optional_component" && r.u8().map_err(e)? == 0 {
                return Ok(());
            }
            soulshale_nbt::read::skip_network(r.rest(), &mut soulshale_nbt::read::Budget::network())
                .map_err(|e| e.to_string())?
        }
        "optional_block_pos" => {
            if r.u8().map_err(e)? == 0 {
                0
            } else {
                8
            }
        }
        "optional_living_entity_reference" => {
            if r.u8().map_err(e)? == 0 {
                0
            } else {
                16
            }
        }
        "optional_global_pos" => {
            if r.u8().map_err(e)? != 0 {
                let n = r.varint().map_err(e)?;
                r.skip(usize::try_from(n).map_err(|e| e.to_string())?)
                    .map_err(e)?;
                8
            } else {
                0
            }
        }
        "item_stack" => {
            soulshale_protocol::item::ItemStack::decode_plain(r).map_err(e)?;
            0
        }
        "particle" => {
            skip_particle(r)?;
            0
        }
        "particles" => {
            let n = r.varint().map_err(e)?;
            for _ in 0..n {
                skip_particle(r)?;
            }
            0
        }
        "resolvable_profile" => soulshale_protocol::components::value_len(
            soulshale_protocol::components::ids::PROFILE,
            r.rest(),
        )
        .map_err(e)?,
        other => return Err(format!("cannot measure serializer {other}")),
    };
    r.skip(fixed).map_err(e)
}
