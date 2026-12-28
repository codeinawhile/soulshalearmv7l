//! A headless Bedrock client moves like a real one, with positions rounded to `f32`: it jumps in
//! a tunnel two blocks high and runs up steps without being sent back. It closes a chest, and
//! the server closes one while the client holds its items.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "tests may unwrap, index and do unchecked arithmetic on the values they build"
)]

use std::time::{Duration, Instant};

use soulshale_bedrock::client::{
    self, AuthInput, Client, RequestAction as A, container, input_flag as flag, packet_id as id,
};
use soulshale_server::{ServerBuilder, VanillaPack};

const TIMEOUT: Duration = Duration::from_secs(30);
const EYE: f64 = 1.62;

struct Player {
    c: Client,
    own: u64,
    feet: [f64; 3],
    /// Sent somewhere since the last tick.
    moved: bool,
    /// Times the server sent the player somewhere.
    teleports: usize,
    tick: u64,
    ticker: tokio::time::Interval,
    seen: Vec<(u32, Vec<u8>)>,
}

impl Player {
    async fn join(addr: std::net::SocketAddr) -> Self {
        let mut c = Client::connect(addr, "2535400000000021", "Digger")
            .await
            .expect("Bedrock login");
        let start = c.recv(id::START_GAME).await.expect("start_game");
        let (own, eye) = client::read_start_game(&start).unwrap();
        c.send(id::REQUEST_CHUNK_RADIUS, &[8, 8]).await.unwrap();
        c.recv(id::PLAY_STATUS).await.expect("spawn");
        c.send(
            id::SET_LOCAL_PLAYER_AS_INITIALIZED,
            &[u8::try_from(own).unwrap()],
        )
        .await
        .unwrap();
        Self {
            c,
            own: u64::try_from(own).unwrap(),
            feet: [
                f64::from(eye[0]),
                f64::from(eye[1]) - EYE,
                f64::from(eye[2]),
            ],
            moved: false,
            teleports: 0,
            tick: 0,
            ticker: tokio::time::interval(Duration::from_millis(50)),
            seen: Vec::new(),
        }
    }

    /// One client tick that moved up by `up`.
    async fn tick(&mut self, up: f32) {
        self.ticker.tick().await;
        self.tick += 1;
        // A hair higher and rounded up, the worst case under a ceiling.
        let eye = self.feet[1] + EYE + 1.0e-5;
        let mut y = eye as f32;
        if f64::from(y) <= eye {
            y = y.next_up();
        }
        let mut flags = 1 << flag::VERTICAL_COLLISION;
        if std::mem::take(&mut self.moved) {
            flags |= 1 << flag::HANDLED_TELEPORT;
        }
        let input = AuthInput {
            pitch: 0.0,
            yaw: 0.0,
            position: [self.feet[0] as f32, y, self.feet[2] as f32],
            head_yaw: 0.0,
            move_vector: [0.0; 2],
            flags,
            tick: self.tick,
            delta: [0.0, up, 0.0],
        };
        let body = client::auth_input(&input, self.c.version());
        self.c.send(id::PLAYER_AUTH_INPUT, &body).await.unwrap();
        while let Ok((p, body)) = self.c.next(Duration::from_millis(1)).await {
            assert_ne!(p, id::DISCONNECT, "disconnected");
            if p == id::MOVE_PLAYER
                && let Some((who, [x, y, z])) = client::read_move_player(&body)
                && who == self.own
            {
                self.feet = [f64::from(x), f64::from(y) - EYE, f64::from(z)];
                self.moved = true;
                self.teleports += 1;
            }
            self.seen.push((p, body));
        }
    }

    /// Ticks until a packet `pid` satisfies `f`; drops the packets up to it.
    async fn until<T>(&mut self, what: &str, pid: u32, f: impl Fn(&[u8]) -> Option<T>) -> T {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let found = self
                .seen
                .iter()
                .enumerate()
                .filter(|(_, (p, _))| *p == pid)
                .find_map(|(i, (_, b))| Some((i, f(b)?)));
            if let Some((i, found)) = found {
                self.seen.drain(..=i);
                return found;
            }
            assert!(Instant::now() < deadline, "timed out: {what}");
            self.tick(0.0).await;
        }
    }

    async fn rest(&mut self) {
        for _ in 0..10 {
            self.tick(0.0).await;
        }
    }

    async fn use_block(&mut self, pos: [i32; 3]) {
        let body = client::use_item_on(self.c.version(), pos, 1, 0, [0.5, 1.0, 0.5]);
        self.c.send(id::INVENTORY_TRANSACTION, &body).await.unwrap();
    }

    /// Opens the chest at `pos` and returns its window.
    async fn open(&mut self, pos: [i32; 3]) -> u8 {
        self.use_block(pos).await;
        let window = self
            .until("chest open", id::CONTAINER_OPEN, |b| Some(b[0]))
            .await;
        self.until("chest content", id::INVENTORY_CONTENT, |b| {
            (b[0] == window).then_some(())
        })
        .await;
        window
    }
}

#[test]
fn a_bedrock_player_jumps_climbs_and_closes_chests() {
    let own = format!("soulshale-bedrock-tunnel-{}", std::process::id());
    let dir = std::env::temp_dir().join(own);
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("server.properties"),
        "view-distance=2\nonline-mode=false\nspawn-protection=0\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("soulshale.toml"),
        "profile = \"vanilla\"\n[bedrock]\nenabled = true\nonline-mode = false\n",
    )
    .unwrap();
    std::fs::write(dir.join("eula.txt"), "eula=true\n").unwrap();
    let mut builder = ServerBuilder::new(dir.clone());
    builder.vanilla_pack(VanillaPack::None).network(false);
    let server = builder.start().expect("server starts");
    let addr = server.bedrock_addr().expect("Bedrock frontend runs");
    let handle = server.handle();
    let thread = std::thread::spawn(move || server.run());

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut a = Player::join(addr).await;
        let run = |line: String| handle.console(line);
        run("gamemode survival .Digger".into());
        // High up, where an `f32` is coarse: a tunnel, then a slab, a block and two more steps.
        let (x, z) = (a.feet[0].floor() as i32, a.feet[2].floor() as i32);
        let fill = |from: [i32; 2], to: [i32; 2], block: &str| {
            let (x0, y0, x1, y1) = (x + from[0], from[1], x + to[0], to[1]);
            let (z0, z1) = (z - 2, z + 2);
            run(format!(
                "fill {x0} {y0} {z0} {x1} {y1} {z1} minecraft:{block}"
            ));
        };
        fill([-3, 299], [8, 299], "stone");
        fill([-3, 302], [1, 302], "stone");
        fill([3, 300], [3, 300], "stone_slab");
        fill([4, 300], [6, 300], "stone");
        fill([5, 301], [5, 301], "stone_slab");
        fill([6, 301], [6, 301], "stone");
        run(format!("tp .Digger {x}.5 300 {z}.5"));
        a.until("teleport", id::MOVE_PLAYER, |b| {
            client::read_move_player(b).filter(|(_, p)| p[1] > 300.0)
        })
        .await;
        a.rest().await;
        a.teleports = 0;

        let ceiling = 302.0 - f64::from(1.8_f32);
        for _ in 0..5 {
            for (y, up) in [
                (ceiling, 0.42),
                (ceiling, 0.0),
                (300.1, -0.1),
                (300.0, -0.1),
            ] {
                a.feet[1] = y;
                a.tick(up).await;
            }
        }
        a.rest().await;
        assert_eq!(a.teleports, 0, "sent back under the ceiling");

        // A sprint of 0.28 blocks a tick; the box is 0.6 wide.
        let (from, floor) = (a.feet[0], f64::from(x));
        for i in 1..=21 {
            a.feet[0] = from + 0.28 * f64::from(i);
            let front = a.feet[0] + 0.3 - floor;
            let before = a.feet[1];
            a.feet[1] = match front {
                f if f > 6.0 => 302.0,
                f if f > 5.0 => 301.5,
                f if f > 4.0 => 301.0,
                f if f > 3.0 => 300.5,
                _ => 300.0,
            };
            a.tick((a.feet[1] - before) as f32).await;
        }
        a.rest().await;
        assert_eq!(a.teleports, 0, "sent back on the steps");

        chests(&mut a, &run, [x + 7, 300, z]).await;
    });

    handle.stop();
    thread.join().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// The client closes a chest, then the server does while the client holds five diamonds.
async fn chests(a: &mut Player, run: &impl Fn(String), chest: [i32; 3]) {
    let at = chest.map(|v| v.to_string()).join(" ");
    run(format!("setblock {at} minecraft:chest"));
    run("item replace entity .Digger inventory.0 with minecraft:diamond 5".into());
    a.rest().await;
    let closed = |b: &[u8]| Some((b[0], b[2]));

    let window = a.open(chest).await;
    a.c.send(id::CONTAINER_CLOSE, &[window, 0, 0])
        .await
        .unwrap();
    let answer = a.until("answer", id::CONTAINER_CLOSE, closed).await;
    assert_eq!(answer, (window, 0));

    let window = a.open(chest).await;
    let take = client::stack_request(
        3,
        &[A::Take(
            5,
            (container::INVENTORY, 9),
            (container::CURSOR, 0),
        )],
    );
    a.c.send(id::ITEM_STACK_REQUEST, &take).await.unwrap();
    let taken = a
        .until("take", id::ITEM_STACK_RESPONSE, |b| {
            client::read_stack_response(b)
        })
        .await;
    assert_eq!(taken, (3, true));
    run(format!("setblock {at} minecraft:air"));
    let close = a.until("server closes", id::CONTAINER_CLOSE, closed).await;
    assert_eq!(close, (window, 1));
    a.c.send(id::CONTAINER_CLOSE, &[window, 0, 1])
        .await
        .unwrap();
    a.rest().await;
    assert!(
        a.seen.iter().all(|(p, _)| *p != id::CONTAINER_CLOSE),
        "the client's answer was answered"
    );
    // Neither lost nor doubled.
    run("scoreboard objectives add held dummy".into());
    run("execute store result score .Digger held run clear .Digger minecraft:diamond 0".into());
    run(
        "tellraw .Digger [\"diamonds=\",{\"score\":{\"name\":\".Digger\",\"objective\":\"held\"}}]"
            .into(),
    );
    let count = a
        .until("count", id::TEXT, |b| {
            let i = b.windows(9).position(|w| w == b"diamonds=")?;
            Some(b.get(i + 9..i + 10)?.to_vec())
        })
        .await;
    assert_eq!(count, b"5");
}
