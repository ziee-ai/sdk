//! `declare_repositories!`: two tests running at once each keep the database they were given,
//! and so does the work they spawn.

mod notes {
    #[derive(Debug)]
    pub struct NoteRepository {
        pub pool: sqlx::PgPool,
    }
    impl NoteRepository {
        pub fn new(pool: sqlx::PgPool) -> Self {
            Self { pool }
        }
    }
}

ziee_framework::declare_repositories! { note: NoteRepository => crate::notes }

/// The database name a pool points at (nothing connects).
fn database(pool: &sqlx::PgPool) -> String {
    pool.connect_options().get_database().unwrap_or_default().to_string()
}

fn pool_to(name: &str) -> sqlx::PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .connect_lazy(&format!("postgres://nobody@127.0.0.1:1/{name}"))
        .expect("lazy pool")
}

/// Two tests at once, each with its own runtime and database, both holding theirs at the same time.
fn two_at_once(runtime: fn() -> tokio::runtime::Runtime) {
    let both_given = std::sync::Arc::new(std::sync::Barrier::new(2));
    let run = |name: &'static str| {
        let both_given = both_given.clone();
        std::thread::spawn(move || {
            runtime().block_on(async {
                init_repositories(pool_to(name));
                both_given.wait();
                assert_eq!(database(Repos.pool()), name, "the direct pool");
                assert_eq!(database(&Repos.note.pool), name, "a repository");
                let task = tokio::spawn(async { database(Repos.pool()) }).await.expect("task");
                assert_eq!(task, name, "a spawned task");
                let blocking = tokio::task::spawn_blocking(|| database(Repos.pool())).await.expect("blocking");
                assert_eq!(blocking, name, "blocking work");
                both_given.wait();
            });
        })
    };
    let (a, b) = (run("db_a"), run("db_b"));
    a.join().expect("runtime a");
    b.join().expect("runtime b");
}

#[test]
fn each_runtime_keeps_its_own_database() {
    two_at_once(|| tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime"));
}

#[test]
fn work_on_other_worker_threads_keeps_its_runtimes_database() {
    two_at_once(|| {
        tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().expect("runtime")
    });
}

#[test]
fn outside_any_runtime_the_shared_factory_answers() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
    rt.block_on(async { init_repositories(pool_to("db_shared")) });
    assert!(is_repos_initialized());
    // The other tests of this file may have set the shared factory since: any of theirs is right here.
    let shared = std::thread::spawn(|| database(Repos.pool())).join().expect("thread");
    assert!(["db_a", "db_b", "db_shared"].contains(&shared.as_str()), "{shared}");
}
