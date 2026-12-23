//! `declare_repositories!`: two tests running at once each keep the database they were given.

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

#[test]
fn each_thread_keeps_its_own_database_and_other_threads_share_the_last_one() {
    let both_given = std::sync::Arc::new(std::sync::Barrier::new(2));
    let run = |name: &'static str| {
        let both_given = both_given.clone();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
            rt.block_on(async {
                init_repositories(pool_to(name));
                both_given.wait();
                assert_eq!(database(Repos.pool()), name, "the direct pool");
                assert_eq!(database(&Repos.note.pool), name, "a repository");
            });
        })
    };
    let (a, b) = (run("db_a"), run("db_b"));
    a.join().expect("thread a");
    b.join().expect("thread b");

    // A thread nobody gave a database (a worker) still reaches the shared one.
    assert!(is_repos_initialized());
    let shared = database(Repos.pool());
    assert!(shared == "db_a" || shared == "db_b", "{shared}");
}
