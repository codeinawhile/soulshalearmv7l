//! Guards of the pool's priority rule: what tick threads call never waits for a lock that the
//! workers (at the lowered priority) or the plugin threads take.

use std::sync::mpsc;
use std::time::Duration;

use super::*;

/// Holds the locks of the workers' and the plugin threads' queues, as a worker preempted while
/// it holds them would, and checks that every call of a tick thread still returns.
#[test]
fn tick_side_calls_never_wait_for_a_worker_lock() {
    let pool = Arc::new(ComputePool::new(2).expect("pool"));
    let (ran, runs) = mpsc::channel::<()>();
    let background = pool
        .shared
        .background
        .sorted
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let plugin = pool
        .shared
        .plugin
        .sorted
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let (done, finished) = mpsc::channel();
    let tick = Arc::clone(&pool);
    let tick_thread = soulshale_platform::thread::named("tick side".into())
        .spawn(move || {
            for priority in 0..100 {
                let ran = ran.clone();
                tick.spawn_background(
                    priority,
                    Box::new(move || {
                        let _ = ran.send(());
                    }),
                );
            }
            let ran2 = ran.clone();
            tick.spawn_plugin(
                0,
                Box::new(move || {
                    let _ = ran2.send(());
                }),
            );
            tick.spawn_urgent(Box::new(move || {
                let _ = ran.send(());
            }));
            while tick.help() {}
            let reserved = tick.reserve_gang(1);
            tick.spawn_gang(Vec::new(), reserved);
            done.send(()).expect("send");
        })
        .expect("thread");
    finished
        .recv_timeout(Duration::from_secs(30))
        .expect("a tick-side call waited for a worker's lock");
    drop((background, plugin));
    tick_thread.join().expect("join");
    for _ in 0..102 {
        runs.recv_timeout(Duration::from_secs(30)).expect("job ran");
    }
    pool.shutdown();
}

/// Jobs still run in priority order once the workers get them.
#[test]
fn background_jobs_run_lowest_priority_first() {
    let pool = ComputePool::new(1).expect("pool");
    let (gate_tx, gate_rx) = mpsc::channel::<()>();
    // Keeps the one worker busy until all jobs are queued.
    pool.spawn_background(
        0,
        Box::new(move || {
            let _ = gate_rx.recv();
        }),
    );
    let (tx, rx) = mpsc::channel();
    for priority in [5_u32, 1, 3, 2, 4] {
        let tx = tx.clone();
        pool.spawn_background(
            priority,
            Box::new(move || {
                let _ = tx.send(priority);
            }),
        );
    }
    gate_tx.send(()).expect("send");
    let order: Vec<u32> = (0..5)
        .map(|_| rx.recv_timeout(Duration::from_secs(30)).expect("job ran"))
        .collect();
    assert_eq!(order, [1, 2, 3, 4, 5]);
    pool.shutdown();
}

/// A worker at the lowered priority may not get a core for minutes on a busy host: the shutdown
/// runs what is queued itself and leaves such a worker's job to the end of the process.
#[test]
fn shutdown_does_not_wait_for_a_starved_worker() {
    let limits = crate::budget::Limits {
        cpu: 4.0,
        cpu_source: "test",
        allowed_cpus: 4.0,
        memory: None,
        memory_source: "test",
    };
    let budget = Arc::new(Budget::new(limits, 0, true));
    assert!(budget.lowers_workers());
    let pool = ComputePool::with_budget(1, 1, budget).expect("pool");
    let (started, starts) = mpsc::channel();
    let (gate, gated) = mpsc::channel::<()>();
    pool.spawn_background(
        0,
        Box::new(move || {
            let _ = started.send(());
            let _ = gated.recv();
        }),
    );
    starts
        .recv_timeout(Duration::from_secs(30))
        .expect("the worker started");
    let (ran, runs) = mpsc::channel();
    pool.spawn_background(
        1,
        Box::new(move || {
            let _ = ran.send(());
        }),
    );
    let (done, finished) = mpsc::channel();
    let stopping = soulshale_platform::thread::named("stop".to_owned())
        .spawn(move || {
            pool.shutdown();
            let _ = done.send(());
        })
        .expect("thread");
    let ended = finished.recv_timeout(Duration::from_secs(30));
    drop(gate);
    ended.expect("the shutdown waited for a job that gets no core");
    runs.try_recv().expect("the queued job ran");
    stopping.join().expect("join");
}

/// Plugin code of a chunk job runs at the normal priority, not on the worker that may lose its core
/// with the plugin's lock: with its chunk jobs' key and its panic, and on the worker only while no
/// other thread takes it.
#[test]
fn plugin_code_of_a_lowered_worker_runs_at_the_normal_priority() {
    let limits = crate::budget::Limits {
        cpu: 4.0,
        cpu_source: "test",
        allowed_cpus: 4.0,
        memory: None,
        memory_source: "test",
    };
    let budget = Arc::new(Budget::new(limits, 0, true));
    let pool = Arc::new(ComputePool::with_budget(1, 1, budget).expect("pool"));
    let compute = crate::compute::Compute::new(Arc::clone(&pool) as Arc<dyn Scheduler>);
    let (tx, rx) = mpsc::channel();
    let ask = |compute: &crate::compute::Compute| {
        let (worker, tx) = (compute.clone(), tx.clone());
        compute.spawn_background(0, move || {
            assert!(on_lowered_worker());
            let there = soulshale_handover::as_job(7, || {
                worker.at_normal_priority(|| (on_lowered_worker(), soulshale_handover::job()))
            });
            let panicked = panic::catch_unwind(AssertUnwindSafe(|| {
                worker.at_normal_priority(|| panic!("a handler"));
            }));
            let _ = tx.send((there, panicked.is_err()));
        });
        rx.recv_timeout(Duration::from_secs(30))
            .expect("the worker got its answers")
    };
    // The first call only asks for the threads: the worker cannot start them.
    assert_eq!(ask(&compute), ((true, 7), true));
    assert_eq!(ask(&compute), ((false, 7), true));
    // A plugin task that does not return keeps the only thread.
    let (gate, gated) = mpsc::channel::<()>();
    let (started, starts) = mpsc::channel();
    compute.spawn_plugin(0, move || {
        let _ = started.send(());
        let _ = gated.recv();
    });
    starts
        .recv_timeout(Duration::from_secs(30))
        .expect("the task started");
    assert_eq!(ask(&compute), ((true, 7), true));
    drop(gate);
    pool.shutdown();
}

/// A pool as a server with a budget has it (plugin threads), and one whose workers run the
/// plugin jobs, each with one thread for them.
fn pools() -> [ComputePool; 2] {
    let limits = crate::budget::Limits {
        cpu: 4.0,
        cpu_source: "test",
        allowed_cpus: 4.0,
        memory: None,
        memory_source: "test",
    };
    let budget = Arc::new(Budget::new(limits, 0, true));
    [
        ComputePool::with_budget(1, 1, budget).expect("pool"),
        ComputePool::new(1).expect("pool"),
    ]
}

/// A plugin's task that never returns does not keep the shutdown; the server's own job queued
/// behind it still runs, a further plugin job does not.
#[test]
fn shutdown_leaves_a_plugin_task_that_never_returns() {
    for pool in pools() {
        let (started, starts) = mpsc::channel();
        let (gate, gated) = mpsc::channel::<()>();
        pool.spawn_plugin(
            0,
            Box::new(move || {
                let _ = started.send(());
                let _ = gated.recv();
            }),
        );
        starts
            .recv_timeout(Duration::from_secs(30))
            .expect("the task started");
        let (ran, runs) = mpsc::channel();
        let also = ran.clone();
        pool.spawn_plugin(
            1,
            Box::new(move || {
                let _ = also.send("plugin");
            }),
        );
        pool.spawn_beside_plugins(
            2,
            Box::new(move || {
                let _ = ran.send("server");
            }),
        );
        let (done, finished) = mpsc::channel();
        let stopping = soulshale_platform::thread::named("stop".to_owned())
            .spawn(move || {
                let _ = done.send(pool.stop_threads(Duration::from_millis(100)));
            })
            .expect("thread");
        let left = finished.recv_timeout(Duration::from_secs(30));
        drop(gate);
        assert_eq!(left.expect("the shutdown waited for the task").len(), 1);
        assert_eq!(runs.iter().collect::<Vec<_>>(), ["server"]);
        stopping.join().expect("join");
    }
}

/// The server's own job is waited for to its end, on a plugin thread and on a worker, however
/// long after the wait for plugins it ends.
#[test]
fn shutdown_waits_for_the_servers_own_jobs() {
    for pool in pools() {
        let (started, starts) = mpsc::channel();
        let (gate, gated) = mpsc::channel::<()>();
        let (ran, runs) = mpsc::channel();
        pool.spawn_beside_plugins(
            0,
            Box::new(move || {
                let _ = started.send(());
                let _ = gated.recv();
                let _ = ran.send(());
            }),
        );
        starts
            .recv_timeout(Duration::from_secs(30))
            .expect("the job started");
        let (done, finished) = mpsc::channel();
        let stopping = soulshale_platform::thread::named("stop".to_owned())
            .spawn(move || {
                let _ = done.send(pool.stop_threads(Duration::ZERO));
            })
            .expect("thread");
        assert!(
            finished.recv_timeout(Duration::from_millis(300)).is_err(),
            "the shutdown cut the server's own job off"
        );
        drop(gate);
        let left = finished.recv_timeout(Duration::from_secs(30));
        assert_eq!(left.expect("the shutdown ended"), Vec::<String>::new());
        runs.try_recv().expect("the job ran to its end");
        stopping.join().expect("join");
    }
}

#[test]
fn the_line_names_the_plugins_left_behind() {
    let active = [("a", "x"), ("b", "y"), ("c", "z"), ("d", "x")]
        .map(|(thread, plugin)| (thread.to_owned(), plugin.to_owned()));
    let line = |left: &[&str]| {
        let left: Vec<String> = left.iter().map(|&t| t.to_owned()).collect();
        left_behind(&left, &active)
    };
    assert_eq!(line(&[]), None);
    assert!(line(&["a"]).is_some_and(|l| l.starts_with("Plugin x: ")));
    assert!(line(&["d", "b", "a"]).is_some_and(|l| l.starts_with("Plugins x, y: ")));
    assert!(line(&["gone"]).is_some_and(|l| l.starts_with("A plugin: ")));
}
