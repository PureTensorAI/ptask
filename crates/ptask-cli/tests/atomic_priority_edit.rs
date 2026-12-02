mod common;
use common::Pt;

#[test]
fn replay_accepts_a_pre_priority_edit_receipt() {
    let pt = Pt::new();
    pt.ok(&["add", "original"]);
    let args = [
        "--idempotency-key",
        "edit-key",
        "edit",
        "PT-1",
        "--title=updated",
    ];
    pt.ok(&args);
    let receipt = ptask_core::event_log::CommandFingerprint::new(
        "Edit",
        r#"Edit(EditArgs { query: "PT-1", deadline: None, clear_deadline: false, title: Some("updated"), desc: None, label: [], unlabel: [] })"#,
    );
    let db = ptask_core::Db::open(pt.dir.path().join("tasks.db")).unwrap();
    let event = ptask_core::event_log::get_by_uuid(&db, "edit-key")
        .unwrap()
        .unwrap();
    assert_eq!(event.command.unwrap().args_sha256, receipt.args_sha256);
    pt.ok(&args);
    let mut changed = args.to_vec();
    changed.push("--priority=4");
    assert!(!pt.run(&changed).status.success());
}

#[test]
fn edit_commits_text_priority_and_journal_together() {
    let pt = Pt::new();
    pt.ok(&["add", "original"]);
    let db = ptask_core::Db::open(pt.dir.path().join("tasks.db")).unwrap();
    pt.ok(&["edit", "PT-1", "--title=updated", "--priority=high"]);
    let summary = |db: &ptask_core::Db| {
        db.with_conn(|c| Ok(c.query_row(
            "SELECT title,priority,(SELECT count(*) FROM pt_event_log WHERE event_type='task.updated')
             FROM tasks WHERE pt_id='PT-1'", [], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))
        )?)).unwrap()
    };
    assert_eq!(summary(&db), ("updated".into(), 3, 1));
    db.with_conn(|c| {
        c.execute_batch("CREATE TRIGGER reject_priority BEFORE INSERT ON interactions
                         WHEN new.action='priority_change' BEGIN SELECT RAISE(ABORT,'priority unavailable'); END;")?;
        Ok(())
    }).unwrap();
    let result = pt.run(&["edit", "PT-1", "--title=partial", "--priority=5"]);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("priority unavailable"));
    assert_eq!(summary(&db), ("updated".into(), 3, 1));
}
