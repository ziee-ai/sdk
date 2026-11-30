//! Port-aliasing measurement: the harness's port pick is a CHECK, not a
//! RESERVATION.
//!
//! Every one of these tests is deterministic WITHOUT timing sleeps: the
//! [`claim_port`] seam takes a *preferred* list, and the harness call site is
//! pinned through `__set_port_preference_for_test`, so the race window under
//! test is reproduced by construction rather than by hoping two threads collide.
//!
//! BASE (unfixed) semantics of [`claim_port`]: return `preferred[0]` unverified.
//! Expected at BASE: T1/T2/T4/T5 all RED. T3 is RED too (the issue's headline:
//! two concurrent `start()`s alias one port; the loser's child exits
//! BIND-FAILED yet its `start()` still returns `Ok` because the readiness poll
//! is answered by the winner's server).
//!
//! T3/T5 do touch the real harness flow including the shared Postgres
//! (template `portaliasbase…` + per-test `test_db_<uuid>` created and reaped on
//! drop) — that is expected and required: the defect only manifests with the
//! full spawn path.

use std::env;
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Barrier;
use std::thread;
use std::time::Duration;

use ziee_test_harness::port_reservation::claim_port;
use ziee_test_harness::{
    __set_port_preference_for_test, HarnessApp, SpawnFacts, SpawnPlan, TestHarness, Variant,
};

/// A port that is free right now: bind, read the OS-assigned number, drop.
/// (A check, not a reservation — which is exactly what seeds the defect.)
fn pick_free_port() -> u16 {
    let l = TcpListener::bind(("127.0.0.1", 0)).expect("bind ephemeral");
    let p = l.local_addr().expect("local addr").port();
    drop(l);
    p
}

fn port_of(base_url: &str) -> u16 {
    base_url
        .rsplit(':')
        .next()
        .expect("base_url has port")
        .parse()
        .expect("port numeric")
}

/// --- T1: 8 threads, one preferred port, all claims must be distinct. --------

#[test]
fn concurrent_claims_are_exclusive() {
    let p = pick_free_port();
    let n = 8;
    let barrier = Barrier::new(n);
    let results: Vec<u16> = thread::scope(|s| {
        let handles: Vec<_> = (0..n)
            .map(|_| {
                let barrier = &barrier;
                s.spawn(move || {
                    barrier.wait();
                    claim_port(&[p])
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });

    let mut distinct = results.clone();
    distinct.sort_unstable();
    distinct.dedup();
    assert_eq!(
        distinct.len(),
        results.len(),
        "claim_port must be exclusive across threads: 8 threads preferred {p} and got {results:?} \
         (BASE behavior: all got {p} — the pick was verified by nobody)"
    );
}

/// --- T2: a port another listener holds must never be claimed. --------------

#[test]
fn claim_refuses_a_port_held_by_another_listener() {
    let p = pick_free_port();
    let listener = TcpListener::bind(("127.0.0.1", p)).expect("hold the port");
    let claimed = claim_port(&[p]);
    drop(listener);
    assert_ne!(
        claimed,
        p,
        "claim_port returned the port {p} while a listener still holds it (BASE behavior: \
         the picker's word is trusted, no probe)"
    );
}

/// --- The minimal app fake for the full-spawn tests. --------------------------
///
/// `binary_name` is the ABSOLUTE path from `env!("CARGO_BIN_EXE_http_peer")`.
/// The harness's `target/debug` walk does `parent.join("target/debug").join(<abs>)`;
/// `PathBuf::join` with an absolute path REPLACES the path, so the walk is a
/// no-op and the absolute path is used as-is — which is load-bearing here,
/// because `CARGO_TARGET_DIR` points the real binary outside the walk's
/// `target/debug` anyway.

#[derive(Clone, Default)]
struct FakeOptions;

struct FakeApp;

impl HarnessApp for FakeApp {
    type Options = FakeOptions;

    fn template_db_base(&self, _variant: Variant) -> String {
        "portaliasbase".to_string()
    }

    fn migration_dirs(&self, _variant: Variant, _manifest_dir: &Path) -> Vec<PathBuf> {
        vec![]
    }

    fn health_path(&self) -> String {
        "/healthz".to_string()
    }

    fn plan_spawn(&self, _opts: &FakeOptions, facts: &SpawnFacts) -> SpawnPlan {
        SpawnPlan {
            binary_name: env!("CARGO_BIN_EXE_http_peer").to_string(),
            // The peer needs only the port line; keep it at top level so the
            // peer's `^\s*port:\s*(\d+)` scan finds it.
            config_yaml: format!("port: {}\n", facts.server_port),
            extra_argv: vec![],
            extra_env: vec![],
            keep_alive: vec![],
        }
    }
}

fn fake_harness() -> TestHarness<FakeApp> {
    TestHarness::new(
        FakeApp,
        PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        Variant::Server,
    )
}

/// --- T3: the issue's headline — two concurrent starts must get distinct ports.

#[test]
fn two_concurrent_starts_get_distinct_ports() {
    let p = pick_free_port();
    __set_port_preference_for_test(Some(vec![p]));

    let h1 = thread::spawn(|| {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async { fake_harness().start(FakeOptions::default()).await })
    });
    let h2 = thread::spawn(|| {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async { fake_harness().start(FakeOptions::default()).await })
    });

    let s1 = h1.join().expect("start #1");
    let s2 = h2.join().expect("start #2");
    let port1 = port_of(&s1.base_url);
    let port2 = port_of(&s2.base_url);

    // At BASE both are P. Observe the sequence in the captured output: one child
    // binds P, the other exits `BIND-FAILED` (stderr) — yet its `start()` still
    // returns Ok, because the readiness poll was answered by the winner's
    // server (any 200 declares ready). A real app then 409/403s on
    // `setup/admin creates the owner`.
    assert_ne!(
        port1,
        port2,
        "two concurrent starts aliased port {p}: base_urls are {} and {} (BASE behavior: the \
         loser's child exited BIND-FAILED while its start() still returned Ok — one readiness \
         poll was answered by the other child's server)",
        s1.base_url,
        s2.base_url,
    );
}

/// --- T4: cross-process claims must be exclusive. -----------------------------
///
/// The subprocess is THIS test binary's `cross_process_claim_holder` test,
/// env-gated: with `FU974_HOLD=1` it claims and sleeps; without the env it
/// returns immediately and passes trivially, so a normal suite run is never
/// reddened by the holder.

#[test]
fn cross_process_claims_are_exclusive() {
    let p = pick_free_port();
    // `--nocapture` is load-bearing: libtest captures the holder test's stdout
    // and would hold CLAIMED= back until the test finishes (60 s), instead of
    // streaming it into our pipe.
    let mut child = Command::new(env::current_exe().expect("current_exe"))
        .arg("--exact")
        .arg("cross_process_claim_holder")
        .arg("--nocapture")
        .env("FU974_HOLD", "1")
        .env("FU974_PORT", p.to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn holder subprocess");

    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let mut claimed_in_other_process: Option<u16> = None;
    // Blocking read_line: the holder prints CLAIMED immediately after its claim,
    // so a line arrives without any sleeping on our side. A fresh line is
    // needed deliberately (CLAIMED is printed while the holder sleeps, keeping
    // stdout open).
    loop {
        line.clear();
        let n = reader.read_line(&mut line).expect("read holder line");
        if n == 0 {
            break;
        }
        if let Some(v) = line.trim().strip_prefix("CLAIMED=") {
            claimed_in_other_process = v.parse().ok();
            break;
        }
    }

    let ours = claim_port(&[p]);
    let _ = child.kill();
    let _ = child.wait();

    let claimed_in_other_process = claimed_in_other_process
        .expect("holder subprocess never printed CLAIMED= (is it the same test binary?)");
    assert_ne!(
        ours,
        claimed_in_other_process,
        "cross-process claim must be exclusive: in-process got {ours} while the other process \
         held {claimed_in_other_process}, both for preferred {p} (BASE behavior: both got {p})"
    );
}

/// The holder T4 spawns. Never claims/sleeps in a normal run.
#[test]
fn cross_process_claim_holder() {
    if env::var("FU974_HOLD").as_deref() != Ok("1") {
        return; // normal run: trivially green; only `--exact` + FU974_HOLD=1 runs it.
    }
    let p: u16 = env::var("FU974_PORT").expect("FU974_PORT").parse().unwrap();
    let claimed = claim_port(&[p]);
    println!("CLAIMED={claimed}");
    thread::sleep(Duration::from_secs(60));
}

/// --- T5: start() must refuse a port a concurrent process holds. --------------
///
/// Deterministic window: the harness's pick is the seamed override `[P]` ("the
/// probe saw it free") while a FOREIGN process ALREADY holds P — the exact
/// pick-to-bind window a concurrent harness spawn sits in.

#[test]
fn start_refuses_a_port_a_concurrent_process_holds() {
    let p = pick_free_port();

    // The foreign concurrent binary: http_peer in `--hold` mode, holding P.
    let mut foreign = Command::new(env!("CARGO_BIN_EXE_http_peer"))
        .arg("--hold")
        .arg(p.to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn foreign holder");
    let mut reader = BufReader::new(foreign.stdout.take().unwrap());
    let mut line = String::new();
    let mut foreign_ready = false;
    loop {
        line.clear();
        let n = reader.read_line(&mut line).expect("read foreign READY");
        if n == 0 {
            break;
        }
        if line.trim().starts_with("READY port=") {
            foreign_ready = true;
            break;
        }
    }
    assert!(
        foreign_ready,
        "foreign http_peer never printed READY — cannot simulate the held port"
    );

    __set_port_preference_for_test(Some(vec![p]));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let spawned = rt.block_on(async { fake_harness().start(FakeOptions::default()).await });
    let returned_port = port_of(&spawned.base_url);

    // The harness child is dead by now (bind failure) — reap it, then the
    // foreign holder, then drop the DB-owning handle; only then assert.
    let _ = foreign.kill();
    let _ = foreign.wait();
    drop(spawned);

    assert_ne!(
        returned_port,
        p,
        "start() accepted port {p} which a concurrent foreign process holds (BASE behavior: the \
         harness child BIND-FAILED, yet the readiness poll was answered by the FOREIGN peer \
         (any 200) and start() returned Ok on the aliased base_url)"
    );
}
