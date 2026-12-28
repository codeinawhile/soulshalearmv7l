//! The `minecraft:dispense_behavior` registry and component (`DispenseBehavior`): the list of
//! steps a dispenser tries with an item until one stops.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;
use soulshale_data::ident::qualify;

use crate::enchant::world::FloatProvider;
use crate::transformer::TransformData;

/// One `DispenseBehavior` of a list.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    DropItem,
    InsertIntoContainer,
    PlaceArmorStand,
    PlaceBoat,
    PlaceMinecart,
    PlaceBlock,
    GrowPlant,
    BrushArmadillo,
    SpawnGolem,
    SpawnWither,
    SpawnMob,
    SpawnTnt,
    EquipSulfurCube,
    Equip,
    EquipChest,
    FillBucket,
    EmptyBucket,
    FillBottle,
    ChargeRespawnAnchor,
    ConvertToMud,
    Ignite,
    Shear,
    Shoot(Shot),
    TransformBlock(Transformer),
}

/// `ShootProjectileDispenseBehavior`.
#[derive(Clone, Debug, PartialEq)]
pub struct Shot {
    /// The start, from the dispenser's centre.
    pub offset: [f64; 3],
    /// How far along its facing.
    pub scale: f64,
    pub uncertainty: f32,
    pub power: f32,
    /// The sound of the shot, else the dispenser's launch.
    pub sound: Option<ShotSound>,
}

/// `ShootProjectileDispenseBehavior.DispenseSound`.
#[derive(Clone, Debug, PartialEq)]
pub struct ShotSound {
    pub sound: String,
    pub volume: FloatProvider,
    pub pitch: FloatProvider,
}

/// The `Holder<BlockTransformer>` of `transform_block`.
#[derive(Clone, Debug, PartialEq)]
pub enum Transformer {
    Id(String),
    Inline(Vec<TransformData>),
}

fn float(v: &Value, range: std::ops::RangeInclusive<f32>) -> Option<f32> {
    match FloatProvider::parse(v)? {
        FloatProvider::Constant(f) if range.contains(&f) => Some(f),
        _ => None,
    }
}

impl Shot {
    fn parse(o: &serde_json::Map<String, Value>) -> Option<Shot> {
        let offset = o.get("offset")?.as_array()?;
        let [x, y, z] = offset.as_slice() else {
            return None;
        };
        let sound = match o.get("sound") {
            None => None,
            Some(s) => Some(ShotSound {
                sound: match s.get("sound")? {
                    Value::String(id) => id.clone(),
                    direct => direct.get("sound_id")?.as_str()?.to_owned(),
                },
                volume: FloatProvider::parse(s.get("volume")?)?,
                pitch: FloatProvider::parse(s.get("pitch")?)?,
            }),
        };
        Some(Shot {
            offset: [x.as_f64()?, y.as_f64()?, z.as_f64()?],
            scale: o.get("scale")?.as_f64()?,
            uncertainty: float(o.get("uncertainty")?, 0.0..=128.0)?,
            power: float(o.get("power")?, 0.0..=128.0)?,
            sound,
        })
    }
}

impl Transformer {
    fn parse(v: &Value) -> Option<Transformer> {
        Some(match v {
            Value::String(id) => Transformer::Id(qualify(id).into_owned()),
            Value::Array(list) => Transformer::Inline(
                list.iter()
                    .map(TransformData::parse)
                    .collect::<Option<Vec<_>>>()?,
            ),
            _ => return None,
        })
    }
}

impl Step {
    fn parse(v: &Value) -> Option<Step> {
        let o = v.as_object()?;
        let kind = qualify(o.get("type")?.as_str()?);
        Some(match kind.strip_prefix("minecraft:")? {
            "drop_item" => Step::DropItem,
            "insert_into_container" => Step::InsertIntoContainer,
            "place_armor_stand" => Step::PlaceArmorStand,
            "place_boat" => Step::PlaceBoat,
            "place_minecart" => Step::PlaceMinecart,
            "place_block" => Step::PlaceBlock,
            "grow_plant" => Step::GrowPlant,
            "brush_armadillo" => Step::BrushArmadillo,
            "spawn_golem_from_carved_pumpkin" => Step::SpawnGolem,
            "spawn_wither_from_wither_skeleton_skull" => Step::SpawnWither,
            "spawn_mob" => Step::SpawnMob,
            "spawn_tnt" => Step::SpawnTnt,
            "equip_sulfur_cube" => Step::EquipSulfurCube,
            "equip" => Step::Equip,
            "equip_chest" => Step::EquipChest,
            "fill_bucket" => Step::FillBucket,
            "empty_bucket" => Step::EmptyBucket,
            "fill_bottle" => Step::FillBottle,
            "charge_respawn_anchor" => Step::ChargeRespawnAnchor,
            "convert_to_mud" => Step::ConvertToMud,
            "ignite" => Step::Ignite,
            "shear" => Step::Shear,
            "shoot_projectile" => Step::Shoot(Shot::parse(o)?),
            "transform_block" => Step::TransformBlock(Transformer::parse(o.get("transformer")?)?),
            _ => return None,
        })
    }

    /// `DispenseBehavior.LIST_CODEC`; `None` when a step is unknown or incomplete.
    pub fn parse_list(v: &Value) -> Option<Arc<[Step]>> {
        v.as_array()?.iter().map(Step::parse).collect()
    }
}

/// The parsed registry.
#[derive(Clone, Debug, Default)]
pub struct DispenseBehaviors(HashMap<String, Arc<[Step]>>);

impl DispenseBehaviors {
    /// Parses the registry entries (`id`, JSON). An invalid one is left out with a warning
    /// (Vanilla refuses the data pack).
    pub fn parse<'a>(entries: impl IntoIterator<Item = (&'a str, Value)>) -> DispenseBehaviors {
        let mut out = HashMap::new();
        for (id, json) in entries {
            match Step::parse_list(&json) {
                Some(steps) => {
                    out.insert(id.to_owned(), steps);
                }
                None => log::warn!("invalid dispense behavior {id}"),
            }
        }
        DispenseBehaviors(out)
    }

    /// The steps of the component value `v`: the id of an entry or a list of its own.
    pub fn resolve(&self, v: &Value) -> Option<Arc<[Step]>> {
        match v {
            Value::String(id) => self.0.get(qualify(id).as_ref()).cloned(),
            list => Step::parse_list(list),
        }
    }
}
