//! Motions far above those of the game, which plugins may set.

use soulshale_base::Vec3;

use crate::level::tests::{flat_level, tick};
use crate::mob::brain::tests::with_tick;
use crate::mob::plugin_motion;

/// The bound keeps every kind of mover far from a whole box of blocks around its way: each ends
/// its tick at the far end, a boat inside another and a cart without a speed limit too.
#[test]
fn a_huge_motion_ends_its_tick() {
    let huge = plugin_motion(Vec3::new(1.0e9, 1.0e300, f64::NEG_INFINITY));
    assert_eq!(huge, Vec3::new(1024.0, 1024.0, -1024.0));
    assert_eq!(
        plugin_motion(Vec3::new(f64::NAN, 20.0, 0.0)),
        Vec3::new(0.0, 20.0, 0.0)
    );
    let mut ends = Vec::new();
    for kind in [
        "pig",
        "arrow",
        "tnt",
        "falling_block",
        "oak_boat",
        "minecart",
    ] {
        let mut level = flat_level();
        let mut load = |kind: &str, uuid: u8| {
            let nbt = soulshale_nbt::snbt::parse_compound(&format!(
                "{{id:\"minecraft:{kind}\",UUID:[I;0,0,0,{uuid}],Pos:[4.5d,-59.0d,4.5d],Time:1}}"
            ))
            .expect("snbt");
            assert!(level.load_entity(nbt), "{kind}");
        };
        load(kind, 1);
        if kind != "arrow" {
            load("oak_boat", 2);
        }
        let ents = &mut level.entities;
        let id = ents.store.by_uuid(1).expect("mover");
        if kind == "minecart" {
            assert!(ents.change_paper(id, |s| s.cart.max_speed = Some(1.0e9)));
        }
        ents.store.get_mut(id).expect("mover").set_velocity(huge);
        with_tick(&mut level, id, 0, |t| match kind {
            "pig" => crate::mob::tick(t.level, t.ents, t.env, t.cx, t.id),
            "arrow" => crate::mob::tick_arrow(t.level, t.ents, t.env, t.cx, t.id),
            "oak_boat" => crate::vehicle::tick_boat(t.level, t.ents, t.env, t.cx, t.id),
            "minecart" => crate::minecart::tick(t.level, t.ents, t.env, t.cx, t.id),
            _ => {}
        });
        if matches!(kind, "tnt" | "falling_block") {
            tick(&mut level);
        }
        let y = level.entities.store.get(id).map(|e| e.pos().y);
        ends.push((kind, y));
    }
    assert!(
        ends.iter().all(|(_, y)| y.is_some_and(|y| y > 900.0)),
        "{ends:?}"
    );
}
