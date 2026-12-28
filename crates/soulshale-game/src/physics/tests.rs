use super::*;

struct Floor;
impl Blocks for Floor {
    fn state(&self, pos: BlockPos) -> BlockState {
        if pos.y < 64 || (pos.y == 64 && pos.x == 2) {
            soulshale_data::block::ids::STONE.default_state()
        } else {
            BlockState::AIR
        }
    }
}

fn mob_box(pos: Vec3) -> Aabb {
    Aabb::new(
        pos.x - 0.3,
        pos.y,
        pos.z - 0.3,
        pos.x + 0.3,
        pos.y + 1.8,
        pos.z + 0.3,
    )
}

#[test]
fn lands_on_the_floor() {
    let mut scratch = Vec::new();
    let moved = collide(
        &Floor,
        mob_box(Vec3::new(0.5, 64.5, 0.5)),
        Vec3::new(0.0, -1.0, 0.0),
        0.6,
        false,
        &mut scratch,
    );
    assert!((moved.y + 0.5).abs() < 1.0e-9);
}

/// A long move ends where the whole box around it would let it end.
#[test]
fn a_long_move_collides_like_a_short_one() {
    let from = mob_box(Vec3::new(-60.5, 90.0, -7.5));
    for way in [
        Vec3::new(200.0, 0.0, 90.0),
        Vec3::new(200.0, -25.5, 90.0),
        Vec3::new(200.0, -40.0, 250.0),
        Vec3::new(-50.0, 40.0, 0.0),
        Vec3::new(0.0, -300.0, 0.0),
    ] {
        let mut scratch = Vec::new();
        let area = from.expand_towards(way.x, way.y, way.z);
        colliders(&Floor, &area, &mut scratch);
        let whole = collide_with_shapes(way, from, &scratch);
        let moved = collide(&Floor, from, way, 0.0, false, &mut scratch);
        assert_eq!(moved, whole, "{way:?}");
    }
}

#[test]
fn steps_up_a_block_only_with_jump_height() {
    let mut scratch = Vec::new();
    // A full block is higher than the 0.6 step height: the move stops at the wall.
    let moved = collide(
        &Floor,
        mob_box(Vec3::new(1.5, 64.0, 0.5)),
        Vec3::new(0.3, 0.0, 0.0),
        0.6,
        true,
        &mut scratch,
    );
    assert!((moved.x - 0.2).abs() < 1.0e-9);
    assert_eq!(moved.y, 0.0);
}

#[test]
fn clip_hits_the_wall() {
    let hit = clip(&Floor, Vec3::new(0.5, 64.5, 0.5), Vec3::new(4.5, 64.5, 0.5));
    assert_eq!(hit.map(|h| h.0), Some(BlockPos::new(2, 64, 0)));
    assert!(clip(&Floor, Vec3::new(0.5, 65.5, 0.5), Vec3::new(4.5, 65.5, 0.5)).is_none());
}

/// Blocks of many shapes, each position by its hash.
struct Mixed(u64);
impl Blocks for Mixed {
    fn state(&self, pos: BlockPos) -> BlockState {
        let mut h = self.0;
        for v in [pos.x, pos.y, pos.z] {
            h = (h ^ u64::from(v as u32)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            h ^= h >> 29;
        }
        let kinds = [
            ids::STONE,
            ids::STONE,
            ids::STONE,
            ids::AIR,
            ids::AIR,
            ids::OAK_FENCE,
            ids::OAK_SLAB,
            ids::SCAFFOLDING,
            ids::POWDER_SNOW,
            ids::SHULKER_BOX,
            ids::MOVING_PISTON,
            ids::BAMBOO,
            ids::HONEY_BLOCK,
            ids::LAVA,
        ];
        kinds[(h % kinds.len() as u64) as usize].default_state()
    }
    fn moving_piston_boxes(
        &self,
        pos: BlockPos,
        out: &mut Vec<[f64; 6]>,
    ) -> Option<&'static CollisionGrid> {
        if self.state(pos).block() == ids::MOVING_PISTON {
            out.push([0.0, -0.5, 0.0, 1.0, 0.5, 1.0]);
        }
        None
    }
}

/// The block below the middle is what the search through all blocks around finds.
#[test]
fn the_block_below_is_the_supporting_block() {
    let mut short = 0;
    for i in 0..40_000_u32 {
        let blocks = Mixed(u64::from(i / 50));
        let step = |n: u32, by: f64| f64::from(i.wrapping_mul(n) >> 20) * by;
        let at = Vec3::new(
            step(2_654_435_761, 0.062_5) - 128.0,
            64.0 + [0.0, 0.0, 0.0, 0.5, 1.0e-7][(i % 5) as usize],
            step(1_597_334_677, 0.047) - 90.0,
        );
        let half = [0.125, 0.3, 0.49, 0.687_5][(i % 4) as usize];
        // Every third box is not around the entity, as after a move over an edge.
        let back = if i % 3 == 0 { 0.4 } else { 0.0 };
        let area = Aabb::new(
            at.x - half - back,
            at.y - 1.0e-6,
            at.z - half,
            at.x + half - back,
            at.y,
            at.z + half,
        );
        for snow in [
            SnowCollision::None,
            SnowCollision::Falling,
            SnowCollision::Solid,
        ] {
            let searched = nearest_block(&blocks, &area, at, at.y, None, snow);
            let found = supporting_block_in_context(&blocks, &area, at, at.y, None, snow);
            assert_eq!(found, searched, "{at:?} {half} {back}");
        }
        short += u32::from(standing::block_below(&blocks, &area, at).is_some());
    }
    assert!(short > 2_000, "{short}");
}
