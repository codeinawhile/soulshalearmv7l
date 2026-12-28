//! Where the client stands: its position without the rounding of Bedrock's `f32` eye position,
//! and the blocks that carry it.
//!
//! The client collides with its own `f32` box and sends the eyes. The feet computed from them
//! can lie a hair inside the block the player touches, which the Java server rejects like a real
//! move into a block. Only such a hair is taken back, always out of the block; the server checks
//! the move as ever.

use soulshale_data::block::{BlockState, ids};

use super::Session;
use super::mining::BlockView;
use crate::entity;
use crate::num::floor_i32;

/// Most a position is off by rounding, whatever its size.
const SLACK_MAX: f64 = 1.0 / 512.0;

/// Coordinates beyond the world border's reach are left alone.
const FAR: f64 = 3.2e7;

/// How far rounding moves the coordinate `v`: a step of its `f32` and the sub-millimetre gap
/// the client keeps to blocks.
pub(super) fn slack(v: f64) -> f64 {
    (v.abs() * f64::from(f32::EPSILON) + 2.0e-5).min(SLACK_MAX)
}

/// Whether `pos` is `target` but for rounding.
pub(super) fn arrived(pos: [f64; 3], target: [f64; 3]) -> bool {
    pos.iter()
        .zip(target)
        .all(|(a, b)| (a - b).abs() <= slack(b))
}

/// The box (minimum, maximum) of a player at `feet` with a Java `width` and `height`.
fn body(feet: [f64; 3], (width, height): (f32, f32)) -> [[f64; 3]; 2] {
    let half = f64::from(width / 2.0);
    let [x, y, z] = feet;
    [
        [x - half, y, z - half],
        [x + half, y + f64::from(height), z + half],
    ]
}

impl BlockView {
    /// The collision boxes of the block at `pos` in the world. Blocks whose shape follows from
    /// their position or from who touches them have none here.
    fn boxes(&mut self, pos: [i32; 3]) -> impl Iterator<Item = [[f64; 3]; 2]> + use<> {
        let state = self
            .get(pos)
            .and_then(|s| u16::try_from(s).ok())
            .map(BlockState)
            .filter(|s| s.is_valid() && !matches!(s.block(), ids::SCAFFOLDING | ids::POWDER_SNOW))
            .filter(|s| s.block().info().max_horizontal_offset == 0.0);
        let [x, y, z] = pos.map(f64::from);
        let shape = state.map_or(&[][..], BlockState::collision_shape);
        shape.iter().map(move |b| {
            [
                [x + b[0], y + b[1], z + b[2]],
                [x + b[3], y + b[4], z + b[5]],
            ]
        })
    }

    /// `feet` moved out of the blocks the box of `size` is in by no more than rounding.
    pub(super) fn unrounded(&mut self, feet: [f64; 3], size: (f32, f32)) -> [f64; 3] {
        if feet.iter().any(|v| v.abs() > FAR) {
            return feet;
        }
        let mut feet = feet;
        let [min, max] = body(feet, size);
        let (from, to) = (min.map(floor_i32), max.map(floor_i32));
        for x in from[0]..=to[0] {
            for z in from[2]..=to[2] {
                // Fences and walls reach into the block above.
                for y in floor_i32(min[1] - 0.5)..=to[1] {
                    for [low, high] in self.boxes([x, y, z]) {
                        let [min, max] = body(feet, size);
                        // The shortest way out: the axis and the signed distance.
                        let mut out = (0usize, f64::INFINITY);
                        let ways = min.iter().zip(max).zip(low.iter().zip(high));
                        for (axis, ((min, max), (low, high))) in ways.enumerate() {
                            let (up, down) = (high - min, max - low);
                            let way = if up <= down { up } else { -down };
                            if up <= 0.0 || down <= 0.0 {
                                out = (axis, f64::INFINITY);
                                break;
                            }
                            if way.abs() < out.1.abs() {
                                out = (axis, way);
                            }
                        }
                        if let Some(v) = feet.get_mut(out.0)
                            && out.1.abs() <= slack(*v)
                        {
                            *v += out.1;
                        }
                    }
                }
            }
        }
        feet
    }

    /// Whether a block carries a player of `width` whose feet are at `feet`.
    pub(super) fn carries(&mut self, feet: [f64; 3], width: f32) -> bool {
        if feet.iter().any(|v| v.abs() > FAR) {
            return false;
        }
        let near = slack(feet[1]);
        let [min, max] = body(feet, (width, 0.0));
        let (from, to) = (min.map(floor_i32), max.map(floor_i32));
        for x in from[0]..=to[0] {
            for z in from[2]..=to[2] {
                for y in floor_i32(feet[1] - 1.5 - near)..=floor_i32(feet[1] + near) {
                    let carried = self.boxes([x, y, z]).any(|[low, high]| {
                        (high[1] - feet[1]).abs() <= near
                            && low[0] < max[0]
                            && high[0] > min[0]
                            && low[2] < max[2]
                            && high[2] > min[2]
                    });
                    if carried {
                        return true;
                    }
                }
            }
        }
        false
    }
}

impl Session {
    /// The own player's width and height: the box of its Java pose (`Avatar.POSES`).
    pub(super) fn own_size(&self) -> (f32, f32) {
        let Some(w) = &self.world else {
            return (0.6, 1.8);
        };
        let scale = self.scale_attribute(w.java_id);
        match w.me.pose {
            entity::POSE_SLEEPING | entity::POSE_DYING => (0.2, 0.2),
            entity::POSE_FALL_FLYING | entity::POSE_SWIMMING | entity::POSE_SPIN_ATTACK => {
                (0.6 * scale, 0.6 * scale)
            }
            entity::POSE_CROUCHING => (0.6 * scale, 1.5 * scale),
            _ => (0.6 * scale, 1.8 * scale),
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::packets::{AuthInput, input};
    use crate::session::EYE;
    use crate::session::skins::tests::session;
    use soulshale_data::block::BlockId;
    use soulshale_protocol::codec::{Decode, Reader};
    use soulshale_protocol::packets::play::clientbound as pcb;
    use soulshale_protocol::packets::play::serverbound::{AcceptTeleportation, MovePlayerPosRot};

    const STANDING: (f32, f32) = (0.6, 1.8);

    fn state(name: &str) -> u32 {
        u32::from(BlockId::by_name(name).unwrap().default_state().0)
    }

    /// A view of one air chunk at 0, 0 (y from 0) with `blocks`.
    pub(in crate::session) fn view(blocks: &[([i32; 3], &str)]) -> BlockView {
        let mut v = BlockView::default();
        let air = || Some(crate::chunk::JavaBlocks::Single(0));
        v.insert(0, 0, 0, (0..20).map(|_| air()).collect());
        for (pos, name) in blocks {
            v.set(*pos, state(name));
        }
        v
    }

    /// The feet the frontend computes from the eyes a client sends: a hair higher and rounded up.
    fn sent(feet: f64) -> f64 {
        let eye = feet + EYE + 1.0e-5;
        let mut sent = crate::num::f32_of(eye);
        if f64::from(sent) <= eye {
            sent = sent.next_up();
        }
        f64::from(sent) - EYE
    }

    #[test]
    fn only_rounding_is_taken_back() {
        let stone = "minecraft:stone";
        let mut v = view(&[
            ([5, 299, 5], stone),
            ([5, 302, 5], stone),
            ([6, 300, 5], stone),
        ]);
        let ceiling = 302.0 - f64::from(1.8_f32);
        let high = [5.5, sent(ceiling), 5.5];
        assert!(high[1] > ceiling + 1.0e-5, "{}", high[1]);
        assert_eq!(v.unrounded(high, STANDING), [5.5, ceiling, 5.5]);
        // The floor and a wall.
        assert_eq!(
            v.unrounded([5.5, 299.99999, 5.5], STANDING),
            [5.5, 300.0, 5.5]
        );
        let wall = 6.0 - f64::from(0.6_f32 / 2.0);
        let beside = v.unrounded([wall + 1.0e-5, 300.0, 5.5], STANDING);
        assert!((beside[0] - wall).abs() < 1.0e-12 && beside[1] == 300.0);
        // A real way into a block stays for the server to reject.
        for feet in [
            [5.5, ceiling + 0.003, 5.5],
            [5.5, 299.99, 5.5],
            [wall + 0.01, 300.0, 5.5],
            [5.5, 298.5, 5.5],
            [f64::from(f32::MAX), 300.0, 5.5],
        ] {
            assert_eq!(v.unrounded(feet, STANDING), feet);
        }
    }

    #[test]
    fn blocks_carry_only_who_stands_on_them() {
        let mut v = view(&[
            ([5, 299, 5], "minecraft:stone"),
            ([5, 300, 5], "minecraft:stone_slab"),
            ([9, 300, 9], "minecraft:oak_fence"),
        ]);
        assert!(v.carries([5.5, 300.5, 5.5], 0.6));
        assert!(v.carries([6.2, 300.0, 5.5], 0.6));
        assert!(v.carries([9.5, 301.5, 9.5], 0.6));
        assert!(!v.carries([6.4, 300.0, 5.5], 0.6), "beside it");
        assert!(!v.carries([5.5, 300.6, 5.5], 0.6), "above it");
        assert!(!v.carries([5.5, 301.0, 5.5], 0.6), "in the air");
    }

    pub(in crate::session) fn input(feet: [f64; 3], flags: u128, up: f32) -> AuthInput {
        let eye = [feet[0], feet[1] + EYE, feet[2]].map(crate::num::f32_of);
        AuthInput {
            pitch: 0.0,
            yaw: 0.0,
            position: eye,
            move_vector: [0.0; 2],
            head_yaw: 0.0,
            flags,
            tick: 77,
            delta: [0.0, up, 0.0],
        }
    }

    #[test]
    fn a_step_keeps_the_ground_and_a_teleport_waits_for_its_position() {
        let mut s = session();
        let (tx, mut rx) = tokio::sync::mpsc::channel(256);
        s.java_tx = Some(tx);
        s.blocks = view(&[([5, 299, 5], "minecraft:stone")]);
        // What the frontend sends for an input: accepted teleport, position and ground.
        let mut step = |s: &mut Session, feet, flags, up| {
            s.auth_input(&input(feet, flags, up), None);
            let (mut accepted, mut moved) = (None, None);
            while let Ok(body) = rx.try_recv() {
                use soulshale_protocol::ids::play::serverbound as ids;
                let mut r = Reader::new(&body);
                match r.varint().unwrap() {
                    ids::ACCEPT_TELEPORTATION => {
                        accepted = Some(AcceptTeleportation::decode(&mut r).unwrap().id);
                    }
                    ids::MOVE_PLAYER_POS_ROT => {
                        let m = MovePlayerPosRot::decode(&mut r).unwrap();
                        moved = Some(([m.x, m.y, m.z], m.flags.on_ground));
                    }
                    _ => {}
                }
            }
            (accepted, moved)
        };
        let ground = 1u128 << input::VERTICAL_COLLISION;
        let spot = [5.5, 300.0, 5.5];
        s.world.as_mut().unwrap().started = true;
        // Stepping up, then the head at a ceiling.
        let (_, moved) = step(&mut s, spot, ground, 0.1);
        assert_eq!(moved.map(|m| m.1), Some(true));
        let (_, moved) = step(&mut s, [5.5, 300.2, 5.5], ground, 0.1);
        assert_eq!(moved.map(|m| m.1), Some(false));

        let back = |id| pcb::PlayerPosition {
            teleport_id: id,
            change: pcb::PositionMoveRotation {
                position: soulshale_protocol::types::Vec3 {
                    x: 5.5,
                    y: 300.0,
                    z: 5.5,
                },
                ..Default::default()
            },
            relatives: 0,
        };
        s.teleport(&back(7));
        // On its way since before the teleport.
        let near = [5.5, 300.05, 5.5];
        let sneak = 1 << input::START_SNEAKING;
        assert_eq!(step(&mut s, near, sneak, 0.0), (None, None));
        assert_eq!(step(&mut s, spot, 0, 0.0), (Some(7), Some((spot, false))));
        assert!(s.world.as_ref().unwrap().sneaking, "started on the way");
        // A client that never says it arrived and stays a little beside goes on after a while.
        s.teleport(&back(8));
        for _ in 0..30 {
            assert_eq!(step(&mut s, near, 0, 0.0), (None, None));
        }
        s.teleport(&back(9));
        let waited = (0..30).find_map(|_| step(&mut s, near, 0, 0.0).0);
        assert_eq!(waited, Some(9));
    }
}
