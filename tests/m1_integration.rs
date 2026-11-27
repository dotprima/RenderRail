#![cfg(feature = "ssr")]

mod common;

use renderrail::db::{self, messages::NewSessionMessage};

#[tokio::test]
async fn migrations_and_crud_smoke() {
    let pool = common::connect_test_db().await;

    db::health_check(&pool)
        .await
        .expect("health_check should succeed");

    let session = db::sessions::create(&pool, "m1-smoke-session", "INTERACTIVE", None, None)
        .await
        .expect("create session should succeed");
    assert_eq!(session.status, "OPEN");
    assert_eq!(session.kind, "INTERACTIVE");

    let batch = vec![
        NewSessionMessage {
            session_id: session.id.clone(),
            seq: 1,
            direction: "in",
            content: Some("hello\n".into()),
            payload: Some(b"hello\n".to_vec()),
        },
        NewSessionMessage {
            session_id: session.id.clone(),
            seq: 2,
            direction: "out",
            content: Some("world\n".into()),
            payload: Some(b"world\n".to_vec()),
        },
    ];
    db::messages::insert_batch(&pool, &batch)
        .await
        .expect("insert_batch should succeed");

    let after_one = db::messages::list_after_seq(&pool, &session.id, 1, 50)
        .await
        .expect("list_after_seq should succeed");
    assert_eq!(after_one.len(), 1);
    assert_eq!(after_one[0].seq, 2);
    assert_eq!(after_one[0].content.as_deref(), Some("world\n"));
    assert_eq!(after_one[0].payload.as_deref(), Some(&b"world\n"[..]));

    let max_seq = db::messages::max_seq(&pool, &session.id)
        .await
        .expect("max_seq should succeed");
    assert_eq!(max_seq, 2);

    let job = db::jobs::create(&pool, "m1 smoke prompt", 3, None, false)
        .await
        .expect("create job should succeed");
    assert_eq!(job.status, "PENDING");

    let claimed = db::jobs::claim_next_pending(&pool)
        .await
        .expect("claim_next_pending should succeed");
    assert!(claimed.is_some());

    // Bersihkan data uji agar database tetap bersih.
    sqlx::query("DELETE FROM jobs WHERE id = ?")
        .bind(&job.id)
        .execute(&pool)
        .await
        .expect("cleanup job");
    sqlx::query("DELETE FROM sessions WHERE id = ?")
        .bind(&session.id)
        .execute(&pool)
        .await
        .expect("cleanup session");
}
