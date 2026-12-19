mod common;
use common::Pt;

const DONE: &[&str] = &[
    "--json",
    "--idempotency-key",
    "batch1",
    "done",
    "alpha",
    "bravo",
];

fn setup() -> Pt {
    let pt = Pt::new();
    pt.ok(&["add", "--raw", "alpha"]);
    pt.ok(&["add", "--raw", "bravo"]);
    pt
}

fn replayed(pt: &Pt) {
    let results: serde_json::Value = serde_json::from_str(&pt.ok(DONE)).unwrap();
    assert_eq!(results[0]["outcome"], "replayed");
    assert_eq!(results[1]["outcome"], "replayed");
    assert_eq!(results[0]["pt_id"], "PT-1");
    assert_eq!(results[1]["pt_id"], "PT-2");
}

#[test]
fn retry_after_new_same_titles_does_not_close_new_tasks() {
    let pt = setup();
    pt.ok(DONE);
    pt.ok(&["add", "--raw", "alpha"]);
    pt.ok(&["add", "--raw", "bravo"]);
    replayed(&pt);
    assert_eq!(pt.json(&["show", "PT-3"])["status"], "todo");
    assert_eq!(pt.json(&["show", "PT-4"])["status"], "todo");
}

#[test]
fn immediate_retry_replays() {
    let pt = setup();
    pt.ok(DONE);
    replayed(&pt);
}

#[test]
fn mismatched_arguments_and_actor_are_rejected() {
    let pt = setup();
    pt.ok(DONE);
    for args in [
        vec!["--idempotency-key", "batch1", "done", "bravo", "alpha"],
        vec![
            "--idempotency-key",
            "batch1",
            "done",
            "alpha",
            "bravo",
            "--note",
            "changed",
        ],
    ] {
        let out = pt.run(&args);
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("idempotency"));
    }
    assert!(!pt.run_as("other", DONE).status.success());
}

#[test]
fn missing_target_stays_missing_on_retry() {
    let pt = Pt::new();
    pt.ok(&["add", "--raw", "alpha"]);
    let first = pt.run(DONE);
    assert!(!first.status.success());
    let first: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(first[0]["outcome"], "completed");
    assert_eq!(first[1]["outcome"], "error");
    pt.ok(&["add", "--raw", "bravo"]);
    let retry = pt.run(DONE);
    assert!(!retry.status.success());
    let retry: serde_json::Value = serde_json::from_slice(&retry.stdout).unwrap();
    assert_eq!(retry[0]["outcome"], "replayed");
    assert_eq!(retry[1], first[1]);
    assert_eq!(pt.json(&["show", "PT-2"])["status"], "todo");
}

#[test]
fn blocked_target_retries_the_original_uuid() {
    let pt = setup();
    pt.ok(&["add", "--raw", "prerequisite"]);
    pt.ok(&["depend", "PT-2", "--on", "PT-3"]);
    let first = pt.run(DONE);
    assert!(!first.status.success());
    let first: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(first[0]["outcome"], "completed");
    assert_eq!(first[1]["outcome"], "error");
    pt.ok(&["done", "PT-3"]);
    pt.ok(&["add", "--raw", "bravo"]);
    let retry: serde_json::Value = serde_json::from_str(&pt.ok(DONE)).unwrap();
    assert_eq!(retry[0]["outcome"], "replayed");
    assert_eq!(retry[1]["pt_id"], "PT-2");
    assert_eq!(retry[1]["outcome"], "completed");
    assert_eq!(pt.json(&["show", "PT-4"])["status"], "todo");
}

#[test]
fn manifest_ids_are_exact_keys_not_user_queries() {
    // A migrated row whose primary key is the bare string "1" must not be
    // re-resolved as the PT-number query "1" (which is another task).
    let pt = setup();
    let db = ptask_core::Db::open(pt.dir.path().join("tasks.db")).unwrap();
    db.with_conn(|c| {
        c.execute(
            "INSERT INTO tasks(id,pt_id,title,created_at,updated_at)
             VALUES('1','PT-99','legacy','2026-12-01T00:00:00Z','2026-12-01T00:00:00Z')",
            [],
        )?;
        Ok(())
    })
    .unwrap();
    pt.ok(&["--idempotency-key", "close99", "done", "PT-99", "PT-2"]);
    assert_eq!(pt.json(&["show", "PT-1"])["status"], "todo");
    assert_eq!(pt.json(&["show", "PT-99"])["status"], "done");
}

#[test]
fn keyed_bulk_retry_keeps_its_original_selection() {
    let pt = Pt::new();
    pt.ok(&["add", "--raw", "original batchtag"]);
    let bulk = [
        "--idempotency-key",
        "bulk1",
        "bulk",
        "search: batchtag",
        "--dismiss",
    ];
    pt.ok(&bulk);
    pt.ok(&["add", "--raw", "new arrival batchtag"]);
    pt.ok(&bulk);
    assert_eq!(pt.json(&["show", "PT-2"])["status"], "todo");
    // A different filter under the same key is refused.
    let other = pt.run(&[
        "--idempotency-key",
        "bulk1",
        "bulk",
        "search: arrival",
        "--dismiss",
    ]);
    assert!(!other.status.success());
    assert_eq!(pt.json(&["show", "PT-2"])["status"], "todo");
}

#[test]
fn done_expected_deadline_advances_a_recurrence_once() {
    let pt = Pt::new();
    pt.ok(&["add", "Daily report every day", "--deadline", "2099-01-01"]);
    let args = ["done", "--expected-deadline", "2099-01-01", "PT-1"];
    pt.ok(&args);
    let second = pt.run(&args);
    assert!(!second.status.success(), "stale occurrence must be refused");
    let deadline = pt.json(&["show", "PT-1"])["deadline"].to_string();
    assert!(deadline.contains("2099-01-02"), "{deadline}");
}

#[test]
fn keyed_bulk_retry_does_not_reopen_the_fate_of_a_task_closed_elsewhere() {
    let pt = Pt::new();
    pt.ok(&["add", "--raw", "prereq"]);
    pt.ok(&["add", "--raw", "blocked batchtag"]);
    pt.ok(&["depend", "PT-2", "--on", "PT-1"]);
    let bulk = [
        "--idempotency-key",
        "bulk2",
        "bulk",
        "search: batchtag",
        "--done",
    ];
    assert!(!pt.run(&bulk).status.success(), "blocked task is a failure");
    pt.ok(&["dismiss", "PT-2"]);
    pt.ok(&["done", "PT-1"]);
    pt.run(&bulk);
    assert_eq!(pt.json(&["show", "PT-2"])["status"], "dismissed");
}
