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
    legacy_row(&pt);
    pt.ok(&["--idempotency-key", "close99", "done", "PT-99", "PT-2"]);
    assert_eq!(pt.json(&["show", "PT-1"])["status"], "todo");
    assert_eq!(pt.json(&["show", "PT-99"])["status"], "done");
}

/// PT-99, stored under the primary key "1".
fn legacy_row(pt: &Pt) {
    sql(
        pt,
        "INSERT INTO tasks(id,pt_id,title,created_at,updated_at)
         VALUES('1','PT-99','legacy','2026-12-01T00:00:00Z','2026-12-01T00:00:00Z')",
    );
}

#[test]
fn receipts_and_replays_name_the_legacy_row_they_acted_on() {
    let pt = setup();
    legacy_row(&pt);
    pt.ok(&["edit", "PT-1", "--deadline", "2030-05-05"]);
    let edit = pt.json(&["edit", "PT-99", "--deadline", "2027-01-01T09:00:00Z"]);
    let stored = "deadline 2027-01-01T09:00:00+00:00";
    assert_eq!(edit["edited"][0], stored, "{edit}");

    let note = ["--idempotency-key", "n", "note", "PT-99", "seen"];
    pt.ok(&note);
    assert_eq!(pt.json(&note)["pt_id"], "PT-99");

    pt.ok(&["done", "PT-1"]);
    let next = ["--idempotency-key", "c", "done", "PT-2", "--claim-next"];
    assert_eq!(pt.json(&next)["claimed_next"]["pt_id"], "PT-99");
    assert_eq!(pt.json(&next)["claimed_next"]["pt_id"], "PT-99");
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
    // dashboard/server.py (PT_STALE_MARKER) answers 422 by matching this.
    let err = String::from_utf8_lossy(&second.stderr);
    assert!(err.contains(" changed since it was read: "), "{err}");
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

#[test]
fn done_expected_deadline_takes_one_task_only() {
    // Neither task has a deadline, so "" matches both: only the one-task
    // guard, not the occurrence check, can refuse this.
    let pt = setup();
    let out = pt.run(&["done", "--expected-deadline", "", "PT-1", "PT-2"]);
    assert!(!out.status.success());
    assert_eq!(pt.json(&["show", "PT-1"])["status"], "todo");
    assert_eq!(pt.json(&["show", "PT-2"])["status"], "todo");
}

#[test]
fn a_keyed_done_is_bound_to_its_expected_deadline() {
    let pt = Pt::new();
    pt.ok(&["add", "Daily report every day", "--deadline", "2099-01-01"]);
    let key = ["--idempotency-key", "occ", "done", "PT-1"];
    let first = [&key[..], &["--expected-deadline", "2099-01-01"]].concat();
    let next = [&key[..], &["--expected-deadline", "2099-01-02"]].concat();
    pt.ok(&first);
    assert!(pt.ok(&first).contains("replayed"));
    // Another occurrence, or none, under the same key is another command.
    for other in [&next[..], &key[..]] {
        let out = pt.run(other);
        assert!(!out.status.success(), "{other:?} replayed");
        assert!(String::from_utf8_lossy(&out.stderr).contains("idempotency"));
    }
    assert_eq!(deadline(&pt, "PT-1"), "2099-01-02");
}

#[test]
fn done_accepts_the_date_that_list_shows() {
    let pt = Pt::new();
    pt.ok(&["add", "Standup every day at 9am"]);
    let stored = deadline(&pt, "PT-1");
    let shown = &stored[..10];
    assert!(stored.len() > 10, "a timed occurrence: {stored}");
    assert!(pt.ok(&["list"]).contains(shown));
    let args = ["done", "--expected-deadline", shown, "PT-1"];
    pt.ok(&args);
    let moved = deadline(&pt, "PT-1");
    assert_ne!(moved, stored);
    assert!(!pt.run(&args).status.success(), "advanced twice");
    assert_eq!(deadline(&pt, "PT-1"), moved);
}

fn deadline(pt: &Pt, id: &str) -> String {
    pt.json(&["show", id])["deadline"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

fn sql(pt: &Pt, stmt: &str) -> usize {
    ptask_core::Db::open(pt.dir.path().join("tasks.db"))
        .unwrap()
        .with_conn(|c| Ok(c.execute(stmt, [])?))
        .unwrap()
}
