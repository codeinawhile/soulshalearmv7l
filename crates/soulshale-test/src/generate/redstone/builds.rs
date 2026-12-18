//! The machines of the `redstone` family, in their own coordinates (they work towards +x).
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    reason = "indices of the machines' few parts (under 10) as coordinates and ticks"
)]

use super::{Act, Build, Pos, Shape};

const WIRE: &str = "minecraft:redstone_wire";
const STONE: &str = "minecraft:stone";
const GLASS: &str = "minecraft:glass";
const BRICKS: &str = "minecraft:stone_bricks";
const SLIME: &str = "minecraft:slime_block";
const POWER: &str = "minecraft:redstone_block";
const AIR: &str = "minecraft:air";

/// Every machine.
pub fn all() -> Vec<Build> {
    vec![
        sorter(),
        door(),
        extender(false),
        extender(true),
        flying_machine(false),
        flying_machine(true),
        zero_tick(),
        update_order(),
    ]
}

fn block(shapes: &mut Vec<Shape>, pos: Pos, state: &'static str) {
    shapes.push(Shape::Block(pos, state));
}

/// Power at `pos` switched by a redstone block: `(tick, on)` pairs.
fn toggles(actions: &mut Vec<Act>, pos: Pos, schedule: &[(u32, bool)]) {
    for (tick, on) in schedule {
        actions.push(Act::Place(*tick, pos, if *on { POWER } else { AIR }));
    }
}

/// The sorted items and their filter hoppers' slices.
const SORTED: [&str; 5] = [
    "minecraft:redstone",
    "minecraft:iron_ingot",
    "minecraft:gold_ingot",
    "minecraft:emerald",
    "minecraft:lapis_lazuli",
];

/// A five-slice hopper item sorter fed by summoned items. Per slice: the stream hopper above
/// a filter hopper (64 + 24 of its item and three named sticks: comparator level 4) that
/// points at its comparator; the comparator's signal runs four wires on glass to a stone
/// that holds the torch locking the hopper below the filter. A second item raises the level
/// to 5, the last wire powers the stone, the torch goes off and the unlocked hopper takes
/// one item into the chest.
fn sorter() -> Build {
    let mut s = Vec::new();
    let mut a = Vec::new();
    let slices = SORTED.len() as i32;
    let last = 4 * (slices - 1) + 3;
    for x in -1..=last {
        block(
            &mut s,
            [x, 3, 0],
            "minecraft:hopper[enabled=true,facing=east]",
        );
    }
    block(
        &mut s,
        [last + 1, 3, 0],
        "minecraft:chest[facing=west,type=single,waterlogged=false]",
    );
    for (i, item) in SORTED.iter().enumerate() {
        let c = 4 * i as i32 + 2;
        block(
            &mut s,
            [c, 2, 0],
            "minecraft:hopper[enabled=true,facing=south]",
        );
        block(
            &mut s,
            [c, 1, 0],
            "minecraft:hopper[enabled=false,facing=down]",
        );
        block(
            &mut s,
            [c, 0, 0],
            "minecraft:chest[facing=north,type=single,waterlogged=false]",
        );
        block(
            &mut s,
            [c, 2, -1],
            "minecraft:comparator[facing=south,mode=compare,powered=false]",
        );
        block(&mut s, [c, 1, -1], GLASS);
        for (x, z) in [(c, -2), (c - 1, -2), (c - 2, -2), (c - 2, -1)] {
            block(&mut s, [x, 2, z], WIRE);
            block(&mut s, [x, 1, z], GLASS);
        }
        block(&mut s, [c - 2, 2, 0], WIRE);
        block(&mut s, [c - 2, 1, 0], STONE);
        block(
            &mut s,
            [c - 1, 1, 0],
            "minecraft:redstone_wall_torch[facing=east,lit=true]",
        );
        a.push(Act::Items(
            1,
            [c, 2, 0],
            vec![
                (0, item, 64, None),
                (1, item, 24, None),
                (2, "minecraft:stick", 1, Some("filter")),
                (3, "minecraft:stick", 1, Some("filter")),
                (4, "minecraft:stick", 1, Some("filter")),
            ],
        ));
    }
    for (i, item) in SORTED.iter().enumerate() {
        a.push(Act::Summon(2 + i as u32, [-1, 4, 0], 0.2, item, 3));
    }
    a.push(Act::Summon(8, [-1, 4, 0], 0.2, "minecraft:cobblestone", 4));
    Build {
        name: "sorter".into(),
        description: "A five-slice hopper item sorter (filter hoppers read by comparators, \
            torch-locked hoppers, wires on glass) sorts 15 summoned items and passes 4 \
            cobblestone to the overflow chest."
            .into(),
        shapes: s,
        actions: a,
        reach: vec![[-1, 5, 0]],
        ticks: 420,
        level_rng: false,
    }
}

/// A 2×2 sticky piston door: a wire bus on a stone lintel powers the upper pistons; the
/// lower ones only by quasi-connectivity, when the upper ones' moves update them.
fn door() -> Build {
    let mut s = Vec::new();
    let mut a = Vec::new();
    for z in -3..=4 {
        block(&mut s, [0, 0, z], STONE);
        block(&mut s, [0, 3, z], STONE);
        block(&mut s, [0, 4, z], WIRE);
    }
    for y in 1..=2 {
        block(
            &mut s,
            [0, y, -2],
            "minecraft:sticky_piston[extended=false,facing=south]",
        );
        block(&mut s, [0, y, -1], BRICKS);
        block(
            &mut s,
            [0, y, 3],
            "minecraft:sticky_piston[extended=false,facing=north]",
        );
        block(&mut s, [0, y, 2], BRICKS);
    }
    toggles(
        &mut a,
        [0, 4, -4],
        &[
            (5, true),
            (40, false),
            (60, true),
            (61, false),
            (80, true),
            (82, false),
            (100, true),
            (100, false),
        ],
    );
    Build {
        name: "door".into(),
        description: "A 2×2 sticky piston door on a wire bus over a stone lintel, its lower \
            pistons powered by quasi-connectivity only; opened and closed with long, two-tick, \
            one-tick and same-tick pulses."
            .into(),
        shapes: s,
        actions: a,
        reach: vec![],
        ticks: 140,
        level_rng: false,
    }
}

/// Three sticky pistons in a line (or a column, `up`) with two blocks and a slime block with
/// a passenger, switched by redstone blocks next to each place a piston can be at, in a
/// sequence with same-tick, one-tick and simultaneous pulses.
fn extender(up: bool) -> Build {
    let mut s = Vec::new();
    let mut a = Vec::new();
    // Line along +x at y 1, or a column along +y at x 0; `at(i)` is the i-th place on it.
    let at = |i: i32| if up { [0, i + 1, 0] } else { [i, 1, 0] };
    // The pad next to the i-th place, and the side the slime block sticks out to.
    let pad = |i: i32| if up { [1, i + 1, 0] } else { [i, 1, -1] };
    let side = |i: i32| if up { [-1, i + 1, 0] } else { [i, 1, 1] };
    let piston = |sticky: bool| -> &'static str {
        match (up, sticky) {
            (true, true) => "minecraft:sticky_piston[extended=false,facing=up]",
            (true, false) => "minecraft:piston[extended=false,facing=up]",
            (false, true) => "minecraft:sticky_piston[extended=false,facing=east]",
            (false, false) => "minecraft:piston[extended=false,facing=east]",
        }
    };
    if up {
        block(&mut s, [0, 0, 0], STONE);
    } else {
        for x in 0..=9 {
            block(&mut s, [x, 0, 0], STONE);
        }
    }
    block(&mut s, at(0), piston(true));
    block(&mut s, at(1), piston(true));
    block(&mut s, at(2), piston(false));
    block(&mut s, at(3), BRICKS);
    block(
        &mut s,
        at(4),
        "minecraft:observer[facing=down,powered=false]",
    );
    block(&mut s, side(1), SLIME);
    let honey = if up { [-1, 2, 1] } else { [1, 1, 2] };
    block(&mut s, honey, "minecraft:honey_block");
    a.push(Act::Summon(1, side(1), 1.0, "minecraft:redstone", 1));
    #[rustfmt::skip]
    let schedule: [(u32, i32, bool); 18] = [
        (5, 0, true), (9, 3, true), (13, 2, true), (20, 3, false), (24, 2, false),
        (28, 0, false), (34, 2, true), (35, 2, false), (40, 1, true), (40, 0, true),
        (46, 1, false), (46, 0, false), (52, 0, true), (52, 0, false), (60, 4, true),
        (61, 1, true), (61, 4, false), (75, 1, false),
    ];
    for (tick, i, on) in schedule {
        a.push(Act::Place(tick, pad(i), if on { POWER } else { AIR }));
    }
    Build {
        name: if up {
            "extender_up".into()
        } else {
            "extender_line".into()
        },
        description: format!(
            "Three pistons {} (two sticky) with stone bricks, an observer and a slime block \
             carrying an item, switched by redstone blocks next to them: pushes of pistons \
             that were moved, extended pistons that cannot move, simultaneous, one-tick and \
             same-tick pulses.",
            if up {
                "in a column pushing up"
            } else {
                "in a line"
            }
        ),
        shapes: s,
        actions: a,
        reach: vec![at(9)],
        ticks: 100,
        level_rng: false,
    }
}

/// The two-piston slime flying machine flying 20 blocks east to an obsidian stopper with an
/// item riding on it. As a world eater (`tnt`) it drags a redstone block over a stone field
/// with TNT every third block: the TNT primes as the block passes and blows up the ground
/// behind the machine.
fn flying_machine(tnt: bool) -> Build {
    let mut s = Vec::new();
    let mut a = Vec::new();
    block(
        &mut s,
        [0, 0, 0],
        "minecraft:sticky_piston[extended=false,facing=east]",
    );
    block(&mut s, [0, 1, 0], SLIME);
    block(&mut s, [1, 0, 0], SLIME);
    block(
        &mut s,
        [1, 1, 0],
        "minecraft:sticky_piston[extended=false,facing=west]",
    );
    block(
        &mut s,
        [2, 0, 0],
        "minecraft:observer[facing=east,powered=false]",
    );
    block(
        &mut s,
        [-1, 1, 0],
        "minecraft:observer[facing=west,powered=false]",
    );
    block(&mut s, [22, 0, 0], "minecraft:obsidian");
    a.push(Act::Summon(1, [0, 2, 0], 0.0, "minecraft:redstone", 2));
    a.push(Act::Place(3, [-2, 1, 0], STONE));
    if tnt {
        block(&mut s, [1, -1, 0], SLIME);
        block(&mut s, [1, -2, 0], POWER);
        s.push(Shape::Fill([-2, -6, -2], [22, -3, 2], STONE));
        for x in (4..=19).step_by(3) {
            block(&mut s, [x, -3, 0], "minecraft:tnt[unstable=false]");
        }
    }
    Build {
        name: if tnt {
            "world_eater".into()
        } else {
            "flying_machine".into()
        },
        description: if tnt {
            "A slime flying machine dragging a redstone block over a stone field with TNT \
             every third block: each TNT primes as it passes and blows up the ground (and \
             items) behind the machine; 20 blocks to an obsidian stopper."
                .into()
        } else {
            "A two-piston slime flying machine with an item on it flies 20 blocks east to an \
             obsidian stopper."
                .into()
        },
        shapes: s,
        actions: a,
        reach: vec![[23, 3, 0]],
        ticks: if tnt { 300 } else { 260 },
        level_rng: tnt,
    }
}

/// Pulses of 0 (on and off before the same tick), 1, 2 and 3 ticks on a sticky piston with a
/// block, one with a slime block and its neighbour, a plain piston, and a sticky piston that
/// moves a redstone block next to a lamp; observers watch each piston head and drive wire to
/// lamps.
fn zero_tick() -> Build {
    let mut s = Vec::new();
    let mut a = Vec::new();
    let pistons = [
        ("minecraft:sticky_piston[extended=false,facing=up]", BRICKS),
        ("minecraft:sticky_piston[extended=false,facing=up]", SLIME),
        ("minecraft:piston[extended=false,facing=up]", BRICKS),
        ("minecraft:sticky_piston[extended=false,facing=up]", POWER),
    ];
    for (i, (piston, top)) in pistons.iter().enumerate() {
        let x = 4 * i as i32;
        block(&mut s, [x, 0, 0], STONE);
        block(&mut s, [x, 1, 0], piston);
        block(&mut s, [x, 2, 0], top);
        // The observer watches the head's place and powers the wire behind it.
        block(
            &mut s,
            [x, 2, 1],
            "minecraft:observer[facing=north,powered=false]",
        );
        block(&mut s, [x, 1, 2], STONE);
        block(&mut s, [x, 2, 2], WIRE);
        block(&mut s, [x, 1, 3], STONE);
        block(&mut s, [x, 2, 3], WIRE);
        block(&mut s, [x, 2, 4], "minecraft:redstone_lamp[lit=false]");
        // Pulses at the side pad: same tick, 1, 2, 3 ticks, then same tick again.
        toggles(
            &mut a,
            [x - 1, 1, 0],
            &[
                (5, true),
                (5, false),
                (15, true),
                (16, false),
                (25, true),
                (27, false),
                (35, true),
                (38, false),
                (45, true),
                (45, false),
                (46, true),
                (46, false),
            ],
        );
    }
    // Bricks stuck to the slime block; a lamp next to where the redstone block is pushed to.
    block(&mut s, [4, 2, -1], BRICKS);
    block(&mut s, [12, 3, -1], "minecraft:redstone_lamp[lit=false]");
    Build {
        name: "zero_tick".into(),
        description: "Same-tick, one-, two- and three-tick pulses on a sticky piston with a \
            block, one with a slime block and its neighbour, a plain piston and a sticky piston \
            moving a redstone block past a lamp; observers watch the heads and light lamps \
            through wire."
            .into(),
        shapes: s,
        actions: a,
        reach: vec![[13, 4, 0]],
        ticks: 70,
        level_rng: false,
    }
}

/// A wire cross around a redstone block pad: each arm powers a piston, and two pairs of
/// pistons push rows of blocks into the same cell. Which one wins is the order of their block
/// events, set by the wire's neighbour updates (which follow the hash order of positions in
/// Vanilla). Observers on the pistons light lamps above.
fn update_order() -> Build {
    let mut s = Vec::new();
    let mut a = Vec::new();
    s.push(Shape::Fill([-4, 0, -4], [4, 0, 4], STONE));
    for i in 1..=2 {
        for p in [[i, 1, 0], [-i, 1, 0], [0, 1, i], [0, 1, -i]] {
            block(&mut s, p, WIRE);
        }
    }
    let arms: [(Pos, &str, [Pos; 2]); 4] = [
        (
            [3, 1, 0],
            "minecraft:sticky_piston[extended=false,facing=south]",
            [[3, 1, 1], [3, 1, 2]],
        ),
        (
            [0, 1, 3],
            "minecraft:piston[extended=false,facing=east]",
            [[1, 1, 3], [2, 1, 3]],
        ),
        (
            [-3, 1, 0],
            "minecraft:piston[extended=false,facing=north]",
            [[-3, 1, -1], [-3, 1, -2]],
        ),
        (
            [0, 1, -3],
            "minecraft:sticky_piston[extended=false,facing=west]",
            [[-1, 1, -3], [-2, 1, -3]],
        ),
    ];
    for (p, piston, row) in arms {
        block(&mut s, p, piston);
        for r in row {
            block(&mut s, r, BRICKS);
        }
        block(
            &mut s,
            [p[0], 2, p[2]],
            "minecraft:observer[facing=down,powered=false]",
        );
        block(
            &mut s,
            [p[0], 3, p[2]],
            "minecraft:redstone_lamp[lit=false]",
        );
    }
    toggles(
        &mut a,
        [0, 1, 0],
        &[
            (3, true),
            (20, false),
            (30, true),
            (31, false),
            (40, true),
            (40, false),
            (50, true),
            (70, false),
        ],
    );
    Build {
        name: "update_order".into(),
        description: "A wire cross around a redstone block pad powers four pistons; two pairs \
            push rows of bricks into the same cell, the first block event wins. Observers on \
            the pistons light lamps."
            .into(),
        shapes: s,
        actions: a,
        reach: vec![],
        ticks: 90,
        level_rng: false,
    }
}
