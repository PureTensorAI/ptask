use ptask_core::{Db, NewTask, claims, dag, event_log::EventCtx, tasks};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[test]
fn claim_next_sees_the_prerequisite_committed_by_the_writer_ahead_of_it() {
    static WAITING: AtomicBool = AtomicBool::new(false);
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(dir.path().join("t.db")).unwrap();
    let ctx = EventCtx::test();
    let blocked = tasks::create(&db, NewTask::minimal("preferred"), &ctx).unwrap();
    tasks::update_priority(&db, &blocked.id, 5, &ctx).unwrap();
    let prerequisite = tasks::create(&db, NewTask::minimal("prerequisite"), &ctx).unwrap();
    assert!(dag::next_ready(&db, 0).unwrap().is_empty());
    // Check out the pool so every connection the claiming thread could use
    // signals when SQLite actually blocks it behind our uncommitted writer.
    let mut writer = db.get().unwrap();
    let mut readers: Vec<_> = (0..7).map(|_| db.get().unwrap()).collect();
    for conn in &mut readers {
        conn.busy_handler(Some(|_| {
            WAITING.store(true, Ordering::Release);
            std::thread::sleep(Duration::from_millis(2));
            true
        }))
        .unwrap();
    }
    drop(readers);
    let tx = writer
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    tx.execute(
        "INSERT INTO task_links(from_uuid,to_uuid,kind,created_at)
                VALUES(?1,?2,'depends_on','2026-01-01')",
        [&blocked.id, &prerequisite.id],
    )
    .unwrap();
    let worker_db = db.clone();
    let worker = std::thread::spawn(move || {
        dag::claim_next(&worker_db, &ctx, &[], Some(10))
            .unwrap()
            .unwrap()
    });
    let start = Instant::now();
    while !WAITING.load(Ordering::Acquire) {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "claimer never reached the write lock"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    tx.commit().unwrap();
    let (task, claim) = worker.join().unwrap();
    assert_eq!(task.id, prerequisite.id);
    assert_eq!(claims::get(&db, &task.id).unwrap().unwrap().at, claim.at);
    assert!(claims::get(&db, &blocked.id).unwrap().is_none());
}
