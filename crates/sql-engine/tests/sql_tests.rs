use std::time::{SystemTime, UNIX_EPOCH};
use sql_engine::{DatabaseEngine, QueryResult, SessionState};
use storage_core::Datum;

fn temp_dir(name: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("pg_sql_{name}_{nanos}"));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn ddl_dml_transactions_and_restart_persistence() {
    let dir = temp_dir("sql_e2e");

    {
        let engine = DatabaseEngine::open(&dir).unwrap();
        let mut s = SessionState::default();

        engine
            .execute(&mut s, "CREATE TABLE users (id INT, name TEXT, active BOOL)")
            .unwrap();
        engine
            .execute(
                &mut s,
                "INSERT INTO users VALUES (1, 'alice', true), (2, 'bob', false), (3, 'charlie', true)",
            )
            .unwrap();

        // Test ROLLBACK discards changes
        engine.execute(&mut s, "BEGIN").unwrap();
        engine
            .execute(&mut s, "INSERT INTO users VALUES (4, 'dave', true)")
            .unwrap();
        engine.execute(&mut s, "ROLLBACK").unwrap();

        // Test UPDATE & DELETE
        engine
            .execute(&mut s, "UPDATE users SET name = 'robert' WHERE id = 2")
            .unwrap();
        engine
            .execute(&mut s, "DELETE FROM users WHERE id = 3")
            .unwrap();

        let res = engine
            .execute(&mut s, "SELECT id, name FROM users ORDER BY id ASC")
            .unwrap();
        match &res[0] {
            QueryResult::Rows { rows, .. } => {
                assert_eq!(
                    rows,
                    &vec![
                        vec![Datum::Int4(1), Datum::Text("alice".into())],
                        vec![Datum::Int4(2), Datum::Text("robert".into())],
                    ]
                );
            }
            other => panic!("expected rows, got {other:?}"),
        }
    }

    // Reopen from disk and verify durability
    let engine2 = DatabaseEngine::open(&dir).unwrap();
    let mut s2 = SessionState::default();
    let res = engine2
        .execute(&mut s2, "SELECT name FROM users WHERE id = 2")
        .unwrap();
    match &res[0] {
        QueryResult::Rows { rows, .. } => {
            assert_eq!(rows, &vec![vec![Datum::Text("robert".into())]]);
        }
        other => panic!("expected rows, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&dir);
}
