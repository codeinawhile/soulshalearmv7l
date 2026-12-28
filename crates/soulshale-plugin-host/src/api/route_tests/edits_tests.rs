//! The event about bulk edits (`BLOCKS_EDITED`): what it says, whom the captures it lends
//! answer, and a world whose owner waits for a listener.

use soulshale_abi::chunks::chunk_limits::MAX_SHARED_CAPTURES;
use soulshale_abi::events::subscribe_flag::NESTED;
use soulshale_abi::events::{self as ev, SubscribeSpec, edit_cause, edit_limits, event};
use soulshale_abi::{Ctx, EventHeader, Status, Str, Uuid, priority, size_of};

use super::*;
use crate::api::HostCall;
use crate::api::chunks::{ChunkCaptured, ChunkRead, ChunksHost as _, held_capture};
use crate::api::events::EventsHost as _;
use crate::context::Calling;
use crate::events::bus::{CallState, with_call_state};
use crate::{EditSource, EditedChunk};

/// A captured chunk; the test counts the references to what it shares.
struct Fake(#[expect(dead_code, reason = "held for its count")] Arc<()>);

impl ChunkCaptured for Fake {
    fn nbt(&self) -> std::result::Result<Option<Vec<u8>>, Status> {
        Ok(None)
    }

    fn read(&self, _: &mut ChunkRead<'_>, _: bool) -> std::result::Result<(), Status> {
        Ok(())
    }
}

/// What a test does with an event.
type Listener<'a> = dyn Fn(Ctx, &ev::BlocksEditedEvent) + Sync + 'a;

#[allow(
    clippy::cast_ptr_alignment,
    reason = "the header is the start of a whole record of the kind"
)]
extern "C" fn listener(user: *mut std::ffi::c_void, ctx: Ctx, header: *mut EventHeader) -> Status {
    // SAFETY: the test keeps the listener while it fires events, and the host lends the record
    // of the kind for the call.
    let (listener, event) = unsafe {
        (
            &*user.cast::<&Listener<'_>>(),
            &*header.cast::<ev::BlocksEditedEvent>(),
        )
    };
    listener(ctx, event);
    status::OK
}

struct Test {
    host: PluginHost,
    behind: WriteBehind,
}

impl Test {
    fn new(host: PluginHost) -> Test {
        let behind = WriteBehind::new(Arc::new(AtomicBool::new(false)));
        Test { host, behind }
    }

    fn call<'a>(&'a self, plugin: &'a Arc<Plugin>) -> HostCall<'a> {
        HostCall {
            inner: &self.host.inner,
            plugin,
        }
    }

    fn listen(&self, plugin: &Arc<Plugin>, listener: &&Listener<'_>) {
        let spec = SubscribeSpec {
            size: size_of::<SubscribeSpec>(),
            kind: event::BLOCKS_EDITED,
            priority: priority::NORMAL,
            flags: NESTED,
            run: self::listener,
            drop: None,
            user: std::ptr::from_ref(listener).cast_mut().cast(),
        };
        self.call(plugin).subscribe(&spec).expect("it listens");
    }

    /// `plugin` edited `chunks` of `world`.
    fn edit(
        &self,
        plugin: &Plugin,
        (world, number): (WorldHandle, &AtomicU64),
        source: &EditSource<'_>,
        chunks: &[EditedChunk],
    ) {
        let mut world = Step {
            handle: world,
            behind: &self.behind,
        };
        let _calling = Calling::new(Some(crate::context::Caller::of(plugin, 0)));
        self.host.blocks_edited(&mut world, number, source, chunks);
    }
}

/// `count` edited chunks in a row, whose captures share `shared`.
fn chunks(count: i32, shared: &Arc<()>) -> Vec<EditedChunk> {
    let chunk = |x| EditedChunk {
        x,
        z: -1,
        sections: vec![-4, 3],
        before: Arc::new(Fake(Arc::clone(shared))),
    };
    (0..count).map(chunk).collect()
}

/// The texts and chunks of an event, with the sections of each chunk.
type Lists<'a> = ([&'a str; 2], Vec<(&'a ev::EditedChunk, &'a [i32])>);

/// The plugin and the label of an event, and its chunks.
fn lists(e: &ev::BlocksEditedEvent) -> Lists<'_> {
    // SAFETY: the record is lent for the handler's call, with its texts and lists.
    unsafe {
        let chunks = e.chunks.as_slice().iter();
        (
            [e.plugin, e.label].map(|text| text.to_str().expect("UTF-8")),
            chunks.map(|c| (c, c.sections.as_slice())).collect(),
        )
    }
}

/// The source `raw`, checked as in a plugin's call.
fn checked(raw: &ev::EditSource) -> Result<EditSource<'_>> {
    // SAFETY: the tests' labels outlive their records.
    unsafe { EditSource::of(raw) }
}

fn source(cause: u32, label: Str) -> ev::EditSource {
    ev::EditSource {
        size: size_of::<ev::EditSource>(),
        cause,
        id: Uuid::from_u128(1),
        player: Uuid::from_u128(2),
        of: Uuid::from_u128(3),
        label,
    }
}

#[test]
fn a_source_is_checked() {
    let check = |raw: ev::EditSource| checked(&raw).map(drop).map_err(|e| e.code);
    let longest = "x".repeat(edit_limits::MAX_LABEL as usize);
    assert_eq!(
        check(source(edit_cause::ROLLBACK, Str::new(&longest))),
        Ok(())
    );
    assert_eq!(check(source(edit_cause::EDIT, Str::EMPTY)), Ok(()));
    let not_utf8 = Str {
        ptr: b"\xff".as_ptr(),
        len: 1,
    };
    let too_long = format!("{longest}x");
    let refused = [
        source(edit_cause::ROLLBACK + 1, Str::EMPTY),
        source(edit_cause::EDIT, Str::new(&too_long)),
        source(edit_cause::EDIT, Str::new("two\nlines")),
        source(edit_cause::EDIT, not_utf8),
        ev::EditSource {
            size: 8,
            ..source(edit_cause::EDIT, Str::EMPTY)
        },
    ];
    for raw in refused {
        assert_eq!(check(raw), Err(status::INVALID_ARGUMENT), "{:?}", raw.cause);
    }
}

#[test]
fn an_edit_tells_its_source_and_lends_the_chunks_before_it() {
    let (host, editor, _server) = host();
    let logger = plugin_named(&host, "logger", None);
    let test = Test::new(host);
    let shared = Arc::new(());
    let kept = CheckedMutex::new("test.kept", Vec::new());
    let heard: &Listener<'_> = &|_, e| {
        let (texts, chunks) = lists(e);
        let [(chunk, sections)] = chunks[..] else {
            panic!("one chunk");
        };
        assert_eq!(sections, [-4, 3]);
        assert_eq!((chunk.x, chunk.z), (0, -1));
        let named = e.number == 1;
        assert_eq!(texts, ["gate", if named { "/undo" } else { "" }]);
        let ids = [e.edit, e.claimed_player, e.of].map(Uuid::to_u128);
        assert_eq!(ids, if named { [1, 2, 3] } else { [0; 3] });
        assert_eq!(
            e.cause,
            if named {
                edit_cause::UNDO
            } else {
                edit_cause::EDIT
            }
        );

        // Lent: read and shared, not freed.
        assert!(held_capture(logger.abi_id, chunk.before).is_some());
        let call = test.call(&logger);
        assert!(call.release_capture(chunk.before).is_err());
        let own = call.capture_share(chunk.before).expect("shared");
        // The handler may run on the thread that holds its plugin's lock.
        let (state, before) = (CallState::current(), chunk.before);
        let found = || held_capture(logger.abi_id, before).is_some();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                assert!(!found());
                assert!(with_call_state(state, found).0);
                assert!(!found());
            });
        });
        kept.lock().expect("kept").push((before, own));
    };
    let edited = chunks(1, &shared);
    let number = AtomicU64::new(0);
    // Nobody listens: nothing is counted.
    test.edit(&editor, (OTHER, &number), &EditSource::NONE, &edited);
    assert!(!test.host.wants_edits());
    test.listen(&logger, &heard);
    assert!(test.host.wants_edits());
    let raw = source(edit_cause::UNDO, Str::new("/undo"));
    let undo = checked(&raw).expect("a source");
    test.edit(&editor, (OTHER, &number), &undo, &edited);
    test.edit(&editor, (OTHER, &number), &EditSource::NONE, &edited);
    // Nothing changed, nothing to tell.
    test.edit(&editor, (OTHER, &number), &EditSource::NONE, &[]);
    drop(edited);

    let kept = std::mem::take(&mut *kept.lock().expect("kept"));
    let [(lent, own), (_, other)] = kept[..] else {
        panic!("two events");
    };
    // A lent handle ends with its handler, a shared one is its plugin's until it goes.
    let call = test.call(&logger);
    assert_eq!(
        call.capture_share(lent).map_err(|e| e.code),
        Err(status::NOT_FOUND)
    );
    let again = call.capture_share(own).expect("shared again");
    let foreign = test.call(&editor).capture_share(own);
    assert_eq!(foreign.map_err(|e| e.code), Err(status::NOT_FOUND));
    assert!(held_capture(editor.abi_id, own).is_none());
    assert_eq!(Arc::strong_count(&shared), 2);
    let foreign = test.call(&editor).release_capture(own);
    assert_eq!(foreign.map_err(|e| e.code), Err(status::NOT_FOUND));
    assert!(call.release_capture(own).is_ok());
    assert!(held_capture(logger.abi_id, again).is_some());
    assert!(held_capture(logger.abi_id, other).is_some());
    test.host.inner.unload(&logger);
    assert_eq!(Arc::strong_count(&shared), 1);
}

#[test]
fn a_large_edit_comes_in_parts_and_each_world_counts_its_own() {
    let (host, editor, _server) = host();
    let logger = plugin_named(&host, "logger", None);
    let test = Test::new(host);
    let shared = Arc::new(());
    let heard = CheckedMutex::new("test.heard", Vec::new());
    let kept = CheckedMutex::new("test.kept", Vec::new());
    let listener: &Listener<'_> = &|_, e| {
        let (_, chunks) = lists(e);
        let mut heard = heard.lock().expect("heard");
        heard.push((e.world.index, e.number, chunks[0].0.x, chunks.len()));
        for (chunk, _) in chunks {
            let own = test.call(&logger).capture_share(chunk.before);
            kept.lock().expect("kept").push(own.map_err(|e| e.code));
        }
    };
    test.listen(&logger, &listener);
    let (one, two) = (AtomicU64::new(0), AtomicU64::new(0));
    let most = MAX_SHARED_CAPTURES;
    assert_eq!(most, edit_limits::MAX_CHUNKS);
    let edited = chunks(most.cast_signed() + 1, &shared);
    test.edit(&editor, (OTHER, &one), &EditSource::NONE, &edited);
    test.edit(&editor, (THIRD, &two), &EditSource::NONE, &edited[..1]);
    let (most, first) = (most as usize, most.cast_signed());
    assert_eq!(
        *heard.lock().expect("heard"),
        [
            (OTHER.index, 1, 0, most),
            (OTHER.index, 2, first, 1),
            (THIRD.index, 1, 0, 1)
        ]
    );
    // The plugin holds as many as it may; one it frees makes room.
    let kept = std::mem::take(&mut *kept.lock().expect("kept"));
    assert!(kept[..most].iter().all(std::result::Result::is_ok));
    assert_eq!(kept[most..], [Err(status::LIMIT); 2]);
    let own = kept[0].expect("shared");
    let call = test.call(&logger);
    assert_eq!(
        call.capture_share(own).map_err(|e| e.code),
        Err(status::LIMIT)
    );
    assert!(call.release_capture(kept[1].expect("shared")).is_ok());
    assert!(call.capture_share(own).is_ok());
    test.host.inner.unload(&logger);
}

/// A handler whose own change fires the event again still reads what its event lent it.
#[test]
fn an_event_within_an_event_keeps_the_outer_captures() {
    let (host, editor, _server) = host();
    let logger = plugin_named(&host, "logger", None);
    let test = Test::new(host);
    let edited = chunks(1, &Arc::new(()));
    let (outer, inner) = (AtomicU64::new(0), AtomicU64::new(0));
    let handles = CheckedMutex::new("test.handles", Vec::new());
    let listener: &Listener<'_> = &|_, e| {
        let before = lists(e).1[0].0.before;
        let first = {
            let mut handles = handles.lock().expect("handles");
            handles.push(before);
            handles[0]
        };
        if e.world.index == OTHER.index {
            test.edit(&logger, (THIRD, &inner), &EditSource::NONE, &edited);
        }
        for handle in [before, first] {
            assert!(held_capture(logger.abi_id, handle).is_some());
        }
    };
    test.listen(&logger, &listener);
    test.edit(&editor, (OTHER, &outer), &EditSource::NONE, &edited);
    let handles = handles.lock().expect("handles");
    assert_eq!(handles.len(), 2);
    assert_ne!(handles[0], handles[1]);
    assert_eq!(inner.load(Ordering::Relaxed), 1);
}

/// While the world's owner waits for the lock of a serialized listener, the lock's holder
/// changes a block of that world: the change waits in the world's queue, so it is not between
/// what the edit left and what the listener captures.
#[test]
fn a_write_while_a_listener_waits_for_its_lock_comes_after_it() {
    let mut server = Server::default();
    server.slots.push((OTHER.index, Slot::new("other")));
    let (host, plugin, server) = host_with(server);
    let logger = plugin_named(&host, "logger", Some(SerialLock::default()));
    let test = Test::new(host);
    let (written, own) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let heard = AtomicBool::new(false);
    let listener: &Listener<'_> = &|ctx, _| {
        assert!(test.behind.is_pending(), "the write came first and waits");
        assert!(!written.load(Ordering::Acquire));
        // A write of the handler itself waits behind it.
        let block = Subject::Block(OTHER, BlockPos { x: 1, y: 2, z: 3 });
        let queued = api::write_or_queue(
            ctx,
            block,
            port_write,
            |_, _| {
                let (written, own) = (Arc::clone(&written), Arc::clone(&own));
                let write: QueuedWrite = Box::new(move |_| {
                    own.store(written.load(Ordering::Acquire), Ordering::Release);
                    Ok(())
                });
                Ok(((), (None, Vec::new(), write)))
            },
            Ok,
        );
        assert!(queued.is_ok());
        assert!(!own.load(Ordering::Acquire));
        heard.store(true, Ordering::Release);
    };
    test.listen(&logger, &listener);
    let edited = chunks(1, &Arc::new(()));
    let (locked, wait_locked) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let (test, server, written, heard) = (&test, &server, &written, &heard);
        let (logger, plugin) = (&logger, &plugin);
        let holder = scope.spawn(move || {
            let lock = logger.serialized.as_ref().expect("serialized");
            let guard = lock.lock(&mut ());
            locked.send(()).expect("send");
            let mut ctx = CallCtx::new(None, plugin);
            let block = Subject::Block(OTHER, BlockPos { x: 1, y: 2, z: 3 });
            let queued = on_owner_or_queue(&mut ctx, &block, port_write, |_, _| {
                let written = Arc::clone(written);
                let write: QueuedWrite = Box::new(move |_| {
                    written.store(true, Ordering::Release);
                    Ok(())
                });
                Ok(((), (None, Vec::new(), write)))
            });
            assert!(queued.is_ok());
            assert!(!heard.load(Ordering::Acquire), "it waits for the lock");
            soulshale_handover::end_leases();
            drop(guard);
        });
        wait_locked.recv().expect("locked");
        let _owned = server.slot(OTHER).own();
        let number = AtomicU64::new(0);
        test.edit(plugin, (OTHER, &number), &EditSource::NONE, &edited);
        holder.join().expect("holder");
    });
    assert!(heard.load(Ordering::Acquire));
    let mut world = Step {
        handle: OTHER,
        behind: &test.behind,
    };
    test.behind.apply(&mut world, false, None);
    assert!(own.load(Ordering::Acquire), "both, in their order");
}
