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
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Barrier;
use std::thread;
use std::time::Duration;

use ziee_test_harness::port_reservation::{claim_port, release_port};
use ziee_test_harness::{
    __set_port_preference_for_test, HarnessApp, SpawnFacts, SpawnPlan, TestHarness, Variant,
};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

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

/// RAII reset for the process-global [`__set_port_preference_for_test`]: the
/// preference is a GLOBAL static, so any test that sets it must restore `None`
/// when it finishes — otherwise the next test's `start()` inherits the previous
/// test's list and the suite is deterministic only under the documented
/// `--test-threads=1` recipe instead of by construction.
struct PrefGuard;

fn set_pref_for_test(preference: Vec<u16>) -> PrefGuard {
    __set_port_preference_for_test(Some(preference));
    PrefGuard
}

impl Drop for PrefGuard {
    fn drop(&mut self) {
        __set_port_preference_for_test(None);
    }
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

    // Release EVERY won claim (all 8 threads won a distinct reserved port, the
    // 7 losers via the picker fallback). A claim's holder thread + PG session
    // + advisory lock stays parked until release; without this the winner
    // leaks for the rest of the process. `release_port` is idempotent — the
    // second call on the same port is a no-op.
    for &port in &results {
        release_port(port);
    }
    release_port(results[0]);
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
    release_port(claimed);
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
    let _pref = set_pref_for_test(vec![p]);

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
/// env-gated: with `HARNESS_HOLD_PORT=1` it claims and sleeps; without the env
/// it returns immediately and passes trivially, so a normal suite run is never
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
        .env("HARNESS_HOLD_PORT", "1")
        .env("HARNESS_CLAIM_PORT", p.to_string())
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
    // Release OUR claim (the subprocess holder was killed above; PG ends its
    // session, which auto-releases its advisory lock).
    release_port(ours);
}

/// The holder T4 spawns. Never claims/sleeps in a normal run.
#[test]
fn cross_process_claim_holder() {
    if env::var("HARNESS_HOLD_PORT").as_deref() != Ok("1") {
        return; // normal run: trivially green; only `--exact` + HARNESS_HOLD_PORT=1 runs it.
    }
    let p: u16 = env::var("HARNESS_CLAIM_PORT")
        .expect("HARNESS_CLAIM_PORT")
        .parse()
        .unwrap();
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

    let _pref = set_pref_for_test(vec![p]);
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

/// --- The dead-child backstop (tip-enforcement, NOT red-at-base) --------------
///
/// T1–T5 pin the reservation (exclusivity + hold + probe): removing the lock
/// reddens them. They do NOT exercise the other half of the fix — the harness's
/// Dead/retry machinery (poll_readiness liveness, bounded re-claim, re-render,
/// re-spawn, diagnostics panic), which a partial revert of the backstop would
/// leave untested. These two tests drive that machinery DETERMINISTICALLY with
/// zero timing sleeps: the fake app's `binary_name` is an ABSOLUTE path to a
/// shell script written to a scratch dir at test time (the harness's binary
/// walk uses `PathBuf::join`, which replaces the path when the argument is
/// absolute — the same load-bearing property the http_peer absolute path
/// uses), and every script invocation appends a line to a marker file in
/// `HARNESS_MARKER`, so the test observes SPAWNS, not elapsed time. They need
/// the shared Postgres like T3/T5: `start()` clones the per-test DB from the
/// template before the spawn loop.
///
/// The scripts are spawned through a `#!/bin/sh` shebang; the harness passes
/// `--config-file <path>` as $1/$2 (see the spawn site in `start()`) — the
/// scripts below verify the positions from the harness side.

/// Scratch dir for the fake-child scripts + the spawn-count markers. A
/// `tempfile::TempDir` under `$TMPDIR`, removed on Drop (also on panic).
#[cfg(unix)]
struct BackstopScratch {
    dir: tempfile::TempDir,
}

#[cfg(unix)]
impl BackstopScratch {
    fn new() -> Self {
        Self {
            dir: tempfile::TempDir::new().expect("create backstop scratch dir"),
        }
    }

    fn marker(&self) -> PathBuf {
        self.dir.path().join("spawn-count")
    }

    /// Write `body` as an executable shell script and return its absolute path.
    fn write_script(&self, body: &str) -> PathBuf {
        let path = self.dir.path().join("fake-child.sh");
        fs::write(&path, body).expect("write fake child script");
        let mut perms = fs::metadata(&path).expect("script metadata").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).expect("chmod +x fake child script");
        path
    }
}

/// The fake app whose spawn is a marker-tallying shell script (Unix-only: the
/// harness spawns `binary_name` directly, so the "binary" must be executable).
#[cfg(unix)]
struct ScriptChildApp {
    script: String,
    marker: PathBuf,
}

#[cfg(unix)]
impl HarnessApp for ScriptChildApp {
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
            binary_name: self.script.clone(),
            config_yaml: format!("port: {}\n", facts.server_port),
            extra_argv: vec![],
            // The marker reaches the script via the harness's `extra_env` seam
            // — the exact mechanism an app uses for per-test overrides.
            extra_env: vec![(
                "HARNESS_MARKER".to_string(),
                self.marker.to_string_lossy().into_owned(),
            )],
            keep_alive: vec![],
        }
    }
}

/// HTTP 200 on `path` from `127.0.0.1:<port>`'s health endpoint, via a single
/// raw request/response (the peer answers any path with 200 OK).
#[cfg(unix)]
fn healthz_returns_200(port: u16) -> bool {
    let mut stream =
        std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect to the retry child");
    stream
        .write_all(
            format!("GET /healthz HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .expect("write GET /healthz");
    let mut response = Vec::new();
    stream.read_to_end(&mut response).expect("read response");
    String::from_utf8_lossy(&response).contains("200 OK")
}

/// Every spawn appends to the marker and dies, so `start()`'s retry loop must
/// run all 5 attempts and then panic with diagnostics. Asserts:
///   * `start()` PANICS (catch_unwind is Err) — the backstop is bounded, not a
///     hang and not a silent Ok;
///   * the marker has EXACTLY 5 lines — the harness spawned the child exactly 5
///     times and no more (a 6th spawn would mean the backstop is unbounded;
///     fewer would mean it gave up early).
#[test]
#[cfg(unix)]
fn backstop_retries_and_panics_after_five_dead_children() {
    let scratch = BackstopScratch::new();
    let marker = scratch.marker();
    let script = scratch.write_script("#!/bin/sh\nprintf 'x\\n' >> \"$HARNESS_MARKER\"\nexit 1\n");

    let harness = TestHarness::new(
        ScriptChildApp {
            script: script.to_string_lossy().into_owned(),
            marker: marker.clone(),
        },
        PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        Variant::Server,
    );
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        rt.block_on(async { harness.start(FakeOptions::default()).await })
    }));
    assert!(
        outcome.is_err(),
        "start() must PANIC after 5 dead-child attempts (the backstop is bounded); \
         it returned Ok instead"
    );

    let marker_text = fs::read_to_string(&marker).expect("marker file written by the dead children");
    let spawns = marker_text.lines().count();
    assert_eq!(
        spawns,
        5,
        "the dead-child fake must be spawned exactly 5 times (the backstop's bound), got {spawns}"
    );
}

/// The first spawn dies (appends + exit 1), the retry's spawn execs the real
/// http_peer against `$2` — the re-rendered `--config-file` — so that child
/// binds and serves. Asserts:
///   * `start()` returns Ok — a real SpawnedServer carrying the retry's port;
///   * the marker has EXACTLY 2 lines — one dead spawn + one retry spawn;
///   * `http://127.0.0.1:<port>/healthz` answers 200 from the RETRY's child —
///     proving the retry re-rendered the plan with the new port and re-spawned
///     against the SAME per-test DB (the harness never re-clones).
#[test]
#[cfg(unix)]
fn backstop_reclaims_when_the_child_dies_once() {
    let scratch = BackstopScratch::new();
    let marker = scratch.marker();
    let http_peer = env!("CARGO_BIN_EXE_http_peer");
    // Invoked as `<script> --config-file <path>` by the harness, so $0 = the
    // script, $1 = `--config-file`, $2 = the config path (verified against the
    // spawn site in `start()`). The marker records EVERY spawn; the first
    // invocation (marker missing/empty = 0 lines) dies, later invocations exec
    // the peer against the just-re-rendered config.
    let script = scratch.write_script(&format!(
        "#!/bin/sh\n\
         if [ ! -s \"$HARNESS_MARKER\" ]; then\n\
             printf 'x\\n' >> \"$HARNESS_MARKER\"\n\
             exit 1\n\
         fi\n\
         printf 'x\\n' >> \"$HARNESS_MARKER\"\n\
         exec '{peer}' --config-file \"$2\"\n",
        peer = http_peer,
    ));

    let harness = TestHarness::new(
        ScriptChildApp {
            script: script.to_string_lossy().into_owned(),
            marker: marker.clone(),
        },
        PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        Variant::Server,
    );
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let spawned = rt.block_on(async { harness.start(FakeOptions::default()).await });
    let port = port_of(&spawned.base_url);

    let marker_text = fs::read_to_string(&marker).expect("marker file written by the children");
    let spawns = marker_text.lines().count();
    assert_eq!(
        spawns,
        2,
        "the fake child must spawn exactly twice (1 dead + 1 retry), got {spawns}"
    );
    assert!(
        healthz_returns_200(port),
        "the retry's child must answer 200 on http://127.0.0.1:{port}/healthz \
         (the retry re-rendered the plan with the new port and re-spawned)"
    );

    // Release the reservation + reap the child + drop the per-test database:
    // the reservation itself was already released at Ready by the harness.
    drop(spawned);
}
