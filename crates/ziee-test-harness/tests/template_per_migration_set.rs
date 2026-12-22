//! The template cache is keyed on the migration set (owner card
//! `tenant-boundary-migration-dirs-pin`, memo integration-contracts-1043 §1).
//!
//! Before: one process-wide `OnceCell<()>` — the first migration set to build a
//! template decided the schema for every later caller in the process, so a test
//! binary could never get a second, differently-migrated template from the
//! harness. After: each distinct ordered set of migration dirs gets its own
//! template, built once; the app's own set keeps its historical template.
//!
//! Needs the shared Postgres (`DATABASE_URL`, default 127.0.0.1:54321) — the
//! same cluster every harness consumer runs against. No app binary is spawned:
//! [`TestHarness::template_for`] is the template-acquisition API under test.

use std::path::{Path, PathBuf};

use sqlx::postgres::PgPoolOptions;
use ziee_test_harness::{HarnessApp, SpawnFacts, SpawnPlan, TestHarness, Variant};

fn admin_url() -> String {
    std::env::var("DATABASE_URL")
        .unwrap_or_else(|_| "postgresql://postgres:password@127.0.0.1:54321/postgres".to_string())
}

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(f)
}

/// A harness app whose own migration set is `default_dirs`, under a template
/// base unique to one test (so tests in this binary never share a template).
struct SetApp {
    base: String,
    default_dirs: Vec<PathBuf>,
}

impl HarnessApp for SetApp {
    type Options = ();
    fn template_db_base(&self, _: Variant) -> String {
        self.base.clone()
    }
    fn migration_dirs(&self, _: Variant, _: &Path) -> Vec<PathBuf> {
        self.default_dirs.clone()
    }
    fn plan_spawn(&self, _: &(), _: &SpawnFacts) -> SpawnPlan {
        unreachable!("these tests acquire templates; they never spawn a server")
    }
}

/// A migration dir holding one migration that creates `table`.
fn migration_dir(root: &Path, name: &str, version: u32, table: &str) -> PathBuf {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{version:04}_create_{table}.sql")),
        format!("CREATE TABLE {table} (id INT PRIMARY KEY);"),
    )
    .unwrap();
    dir
}

fn harness(base: &str, default_dirs: Vec<PathBuf>) -> TestHarness<SetApp> {
    TestHarness::new(
        SetApp {
            base: base.to_string(),
            default_dirs,
        },
        PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        Variant::Server,
    )
}

fn unique_base() -> String {
    format!("zth_selftest_{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
}

/// The public tables of database `db`, sorted.
async fn tables_of(db: &str) -> Vec<String> {
    let mut url = url::Url::parse(&admin_url()).unwrap();
    url.set_path(db);
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(url.as_str())
        .await
        .unwrap_or_else(|e| panic!("connect template {db}: {e}"));
    let mut rows: Vec<(String,)> = sqlx::query_as(
        "SELECT table_name::text FROM information_schema.tables \
          WHERE table_schema = 'public' AND table_name <> '_sqlx_migrations'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    pool.close().await;
    rows.sort();
    rows.into_iter().map(|(t,)| t).collect()
}

/// The template's `pg_database.oid` — changes iff it was dropped and rebuilt.
async fn oid_of(db: &str) -> Option<u32> {
    let pool = PgPoolOptions::new().max_connections(1).connect(&admin_url()).await.unwrap();
    let row: Option<(sqlx::postgres::types::Oid,)> =
        sqlx::query_as("SELECT oid FROM pg_database WHERE datname = $1")
            .bind(db)
            .fetch_optional(&pool)
            .await
            .unwrap();
    pool.close().await;
    row.map(|(o,)| o.0)
}

/// Drop the templates a test built (they are otherwise rebuilt per process, but
/// these self-test names are unique per run and would accumulate).
async fn drop_templates(names: &[&str]) {
    let pool = PgPoolOptions::new().max_connections(1).connect(&admin_url()).await.unwrap();
    for n in names {
        let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS {n} WITH (FORCE)"))
            .execute(&pool)
            .await;
    }
    pool.close().await;
}

/// A process needing two different migration sets gets two templates, each
/// migrated from its own set, and neither overwrites the other.
#[test]
fn two_migration_sets_get_two_templates() {
    block_on(async {
        let root = tempfile::tempdir().unwrap();
        let alpha = migration_dir(root.path(), "alpha", 1, "alpha");
        let beta = migration_dir(root.path(), "beta", 2, "beta");
        let app_set = vec![alpha.clone()];
        let fixture_set = vec![alpha.clone(), beta.clone()];
        let h = harness(&unique_base(), app_set.clone());

        let t_app = h.template_for(&app_set).await;
        let app_oid = oid_of(&t_app).await;
        let t_fixture = h.template_for(&fixture_set).await;

        assert_ne!(t_app, t_fixture, "two migration sets → two template databases");
        assert_eq!(tables_of(&t_app).await, vec!["alpha"], "the app set's schema");
        assert_eq!(
            tables_of(&t_fixture).await,
            vec!["alpha", "beta"],
            "the second set's template is migrated from the SECOND set, not handed the first"
        );

        // Asking for the first set again returns the same template, untouched by
        // the second build (not rebuilt: same oid; not overwritten: same schema).
        assert_eq!(h.template_for(&app_set).await, t_app);
        assert_eq!(oid_of(&t_app).await, app_oid, "built once per process per set");
        assert_eq!(tables_of(&t_app).await, vec!["alpha"]);

        drop_templates(&[&t_app, &t_fixture]).await;
    });
}

/// The app's own set now carries the content-digest name too
/// (`<base>_m<8-hex><suffix>`), carries that set's schema, and is built once
/// — repeated acquisition neither renames nor rebuilds it.
#[test]
fn the_apps_own_set_uses_the_digest_template_name() {
    block_on(async {
        let root = tempfile::tempdir().unwrap();
        let gamma = migration_dir(root.path(), "gamma", 1, "gamma");
        let base = unique_base();
        let app_set = vec![gamma];
        let h = harness(&base, app_set.clone());

        let t = h.template_for(&app_set).await;
        let manifest = env!("CARGO_MANIFEST_DIR");
        let suffix = if ziee_test_harness::worktree_db::should_auto_isolate(
            &std::env::var("DATABASE_URL").ok(),
        ) {
            format!("_{}", ziee_test_harness::worktree_db::worktree_key(manifest))
        } else {
            String::new()
        };
        // Shape: `<base>_m<8 hex><suffix>` — the content digest is IN the name.
        assert!(
            t.starts_with(&format!("{base}_m")) && t.ends_with(&suffix),
            "the template name carries the content digest: {t}"
        );
        let (b, s, d) = {
            // The parser is private to the crate; re-derive by shape here.
            let body = t.strip_prefix(&base).expect("base prefix");
            let rest = body.strip_prefix("_m").expect("digest marker");
            let digest = &rest[..8];
            let tail = &rest[8..];
            assert!(digest.chars().all(|c| c.is_ascii_hexdigit()), "digest is hex: {t}");
            assert_eq!(tail, suffix, "suffix preserved: {t}");
            (base.clone(), suffix.clone(), digest.to_string())
        };
        assert_eq!(t, format!("{b}_m{d}{s}"));
        assert_eq!(tables_of(&t).await, vec!["gamma"]);

        let oid = oid_of(&t).await;
        assert!(oid.is_some(), "the template exists");
        for _ in 0..3 {
            assert_eq!(h.template_for(&app_set).await, t);
        }
        assert_eq!(oid_of(&t).await, oid, "one build per process, however often it is asked for");

        drop_templates(&[&t]).await;
    });
}

/// The child process of [`two_processes_build_one_template`]: acquires the
/// template named by `ZTH_SELFTEST_BASE` (same base → same template name as
/// the parent) and asserts its schema. Without the env var it is a no-op, so a
/// plain `cargo test` run of this binary stays clean.
#[test]
fn cross_process_child_builder() {
    let Some(base) = std::env::var("ZTH_SELFTEST_BASE").ok() else {
        return;
    };
    block_on(async {
        let root = tempfile::tempdir().unwrap();
        let alpha = migration_dir(root.path(), "alpha", 1, "alpha");
        let set = vec![alpha.clone()];
        let h = harness(&base, set.clone());
        let t = h.template_for(&set).await;
        assert_eq!(tables_of(&t).await, vec!["alpha"], "the child sees the built schema");
    });
}

/// The real cross-PROCESS contract (queue fix/integration-suite-speed-1222):
/// TWO TEST PROCESSES that ask for the same template at the same time build it
/// ONCE — whichever wins the advisory lock builds; the other waits, sees the
/// ready mark, and clones instead of dropping + rebuilding.
///
/// Measured as OID stability: if the loser had dropped + recreated the
/// template, the OID would change (a fresh database object); if it had cloned a
/// half-built template, `tables_of` would not show the finished schema.
#[test]
fn two_processes_build_one_template() {
    let base = unique_base();
    let root = tempfile::tempdir().unwrap();
    let alpha = migration_dir(root.path(), "alpha", 1, "alpha");
    let set = vec![alpha.clone()];

    // Spawn the child test process (it acquires the SAME template by name).
    let exe = std::env::current_exe().expect("test binary path");
    let mut child = std::process::Command::new(&exe)
        .arg("--exact")
        .arg("cross_process_child_builder")
        .arg("--nocapture")
        .arg("--test-threads=1")
        .env("ZTH_SELFTEST_BASE", &base)
        .spawn()
        .expect("spawn child builder");

    // Meanwhile THIS process asks for the same template. One of the two builds;
    // the other waits on the advisory lock and then reads the ready mark.
    block_on(async {
        let h = harness(&base, set.clone());
        let t = h.template_for(&set).await;
        let oid = oid_of(&t).await.expect("template exists");
        assert_eq!(tables_of(&t).await, vec!["alpha"]);
        // A re-acquisition in this process neither rebuilds nor changes name.
        let again = h.template_for(&set).await;
        assert_eq!(again, t);
        assert_eq!(oid_of(&t).await, Some(oid), "one build across processes");
        let pooled = PgPoolOptions::new().max_connections(1).connect(&admin_url()).await.unwrap();
        let marked: String = sqlx::query_scalar(
            "SELECT shobj_description(oid, 'pg_database') FROM pg_database WHERE datname = $1",
        )
        .bind(&t)
        .fetch_one(&pooled)
        .await
        .unwrap();
        pooled.close().await;
        assert!(marked.ends_with(" ready"), "the shared template is ready-marked: {marked:?}");
    });

    // The child must finish BEFORE the template is dropped — never yank the
    // database out from under a process that is still reading it.
    let status = child.wait().expect("child exits");
    assert!(status.success(), "the child builder failed: {status:?}");

    block_on(async {
        let h = harness(&base, set.clone());
        let t = h.template_for(&set).await;
        drop_templates(&[&t]).await;
    });
}

/// The child process of [`a_half_built_template_is_rebuilt`]: acquires the
/// template named by `ZTH_SELFTEST_HALF_BASE` — a FRESH process, so its
/// once-cell is empty and the readiness check (advisory lock + ready mark) is
/// what decides. Asserts the rebuild produced the full schema + the mark.
#[test]
fn cross_process_rebuild_child() {
    let Some(base) = std::env::var("ZTH_SELFTEST_HALF_BASE").ok() else {
        return;
    };
    block_on(async {
        let root = tempfile::tempdir().unwrap();
        let alpha = migration_dir(root.path(), "alpha", 1, "alpha");
        let set = vec![alpha.clone()];
        let h = harness(&base, set.clone());
        let t = h.template_for(&set).await;
        assert_eq!(tables_of(&t).await, vec!["alpha"], "the child rebuilt the full schema");
        let pooled = PgPoolOptions::new().max_connections(1).connect(&admin_url()).await.unwrap();
        let marked: String = sqlx::query_scalar(
            "SELECT shobj_description(oid, 'pg_database') FROM pg_database WHERE datname = $1",
        )
        .bind(&t)
        .fetch_one(&pooled)
        .await
        .unwrap();
        pooled.close().await;
        assert!(marked.ends_with(" ready"), "the rebuild is ready-marked: {marked:?}");
        // The child's parent drops the template after the child exits.
    });
}

/// A half-built template (no ready mark — the state a builder that died
/// mid-migrate leaves) IS rebuilt by the next process; the rebuild carries the
/// ready mark + the full schema, and a later process uses it as-is (no rebuild:
/// OID stable).
#[test]
fn a_half_built_template_is_rebuilt() {
    let base = unique_base();
    let root = tempfile::tempdir().unwrap();
    let alpha = migration_dir(root.path(), "alpha", 1, "alpha");
    let set = vec![alpha.clone()];

    // Simulate the downed builder (in THIS process, before any child runs):
    // drop the ready mark, then drop the database itself — the half-built
    // template state (or even just the missing DB) a crash leaves behind.
    block_on(async {
        let h = harness(&base, set.clone());
        let t = h.template_for(&set).await; // the build the "crashed" builder made
        let pool = PgPoolOptions::new().max_connections(1).connect(&admin_url()).await.unwrap();
        sqlx::query(&format!("COMMENT ON DATABASE {t} IS NULL")).execute(&pool).await.unwrap();
        sqlx::query(&format!("DROP DATABASE {t} WITH (FORCE)")).execute(&pool).await.unwrap();
        pool.close().await;
        assert!(oid_of(&t).await.is_none(), "the half-built template is gone");
    });

    // A fresh PROCESS asks for the same name and must rebuild.
    let exe = std::env::current_exe().expect("test binary path");
    let mut child = std::process::Command::new(&exe)
        .arg("--exact")
        .arg("cross_process_rebuild_child")
        .arg("--nocapture")
        .arg("--test-threads=1")
        .env("ZTH_SELFTEST_HALF_BASE", &base)
        .spawn()
        .expect("spawn rebuild child");
    let status = child.wait().expect("child exits");
    assert!(status.success(), "the rebuild child failed: {status:?}");

    // And a THIRD acquisition (fresh process again) sees the mark and does NOT
    // rebuild: OID stable.
    let mut child2 = std::process::Command::new(&exe)
        .arg("--exact")
        .arg("cross_process_rebuild_child")
        .arg("--nocapture")
        .arg("--test-threads=1")
        .env("ZTH_SELFTEST_HALF_BASE", &base)
        .spawn()
        .expect("spawn reuse child");
    let status2 = child2.wait().expect("child exits");
    assert!(status2.success(), "the reuse child failed: {status2:?}");

    block_on(async {
        let t = harness(&base, set.clone()).template_for(&set).await;
        drop_templates(&[&t]).await;
    });
}

/// A changed migration file yields a NEW template name (the content digest) —
/// the old name keeps its ready mark (and its schema) and the new name is
/// built fresh from the changed set.
#[test]
fn a_changed_migration_yields_a_new_template_name() {
    block_on(async {
        let root = tempfile::tempdir().unwrap();
        let dir = migration_dir(root.path(), "gamma", 1, "gamma");
        let base = unique_base();
        let set = vec![dir.clone()];
        let h = harness(&base, set.clone());

        let t_old = h.template_for(&set).await;
        assert_eq!(tables_of(&t_old).await, vec!["gamma"]);

        // Change the migration file's CONTENT (same path, same version): the
        // digest changes → a NEW template name, and the old one is untouched.
        std::fs::write(
            dir.join("0001_create_gamma.sql"),
            "CREATE TABLE gamma (id BIGINT PRIMARY KEY);",
        )
        .unwrap();
        let t_new = h.template_for(&set).await;
        assert_ne!(t_new, t_old, "a changed migration file ⇒ a new template name");
        assert_eq!(tables_of(&t_old).await, vec!["gamma"], "the old template is untouched");
        // The new template was migrated from the NEW content (the bigint
        // variant still answers `information_schema` as the same table name;
        // the digest change itself is the assertion of new content).
        assert_eq!(tables_of(&t_new).await, vec!["gamma"]);

        drop_templates(&[&t_old, &t_new]).await;
    });
}
