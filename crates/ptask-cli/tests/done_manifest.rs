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
    let retry = pt.ok(&bulk);
    assert!(retry.contains("replayed"), "{retry}");
    assert_eq!(pt.json(&["show", "PT-2"])["status"], "todo");
    let retry = pt.json(&bulk);
    assert_eq!(retry["outcome"], "replayed", "{retry}");
    assert_eq!(retry["selected"], 1);
    assert_eq!(retry["matched"], serde_json::json!([]));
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

/// PT-1, a daily task due 2099-01-01, held by its open prerequisite PT-2.
fn blocked_daily() -> Pt {
    let pt = Pt::new();
    pt.ok(&["add", "Daily report every day", "--deadline", "2099-01-01"]);
    pt.ok(&["add", "--raw", "prereq"]);
    pt.ok(&["depend", "PT-1", "--on", "PT-2"]);
    pt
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

/// `pt --json <args>` that may fail: whether it exited 0, and its report.
fn report(pt: &Pt, args: &[&str]) -> (bool, serde_json::Value) {
    let mut full = vec!["--json"];
    full.extend_from_slice(args);
    let out = pt.run(&full);
    let json = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stderr)));
    (out.status.success(), json)
}

const BULK_DAILY: &[&str] = &[
    "--idempotency-key",
    "daily",
    "bulk",
    "due before: 2099-01-02",
    "--done",
];

#[test]
fn keyed_bulk_retry_leaves_the_next_occurrence_alone() {
    let pt = blocked_daily();
    assert!(!pt.run(BULK_DAILY).status.success(), "PT-1 is blocked");
    pt.ok_as("other", &["done", "PT-2"]);
    pt.ok_as("other", &["done", "PT-1"]);
    assert_eq!(deadline(&pt, "PT-1"), "2099-01-02");
    let retry = pt.json(BULK_DAILY);
    assert_eq!(retry["matched"], serde_json::json!([]), "{retry}");
    assert_eq!(retry["failures"], serde_json::json!([]));
    // Still open, so the reply names it rather than calling it handled.
    assert_eq!(retry["moved"][0]["pt_id"], "PT-1", "{retry}");
    assert!(pt.ok(BULK_DAILY).contains("left alone"));
    assert_eq!(deadline(&pt, "PT-1"), "2099-01-02", "skipped an occurrence");
}

#[test]
fn a_recurring_task_that_had_no_deadline_is_pinned_too() {
    for args in [
        &["--idempotency-key", "k", "bulk", "search: water", "--done"][..],
        &["--idempotency-key", "k", "done", "PT-1", "PT-3"],
    ] {
        let pt = Pt::new();
        pt.ok(&["add", "Water every! 3 days", "--deadline", "2099-01-01"]);
        pt.ok(&["add", "--raw", "prereq"]);
        pt.ok(&["add", "--raw", "one-off"]);
        pt.ok(&["depend", "PT-1", "--on", "PT-2"]);
        sql(&pt, "UPDATE tasks SET deadline=NULL WHERE pt_id='PT-1'");
        assert!(!pt.run(args).status.success(), "PT-1 is blocked");
        pt.ok_as("other", &["done", "PT-2"]);
        pt.ok_as("other", &["done", "PT-1"]);
        let once = deadline(&pt, "PT-1");
        pt.run(args);
        assert_eq!(deadline(&pt, "PT-1"), once, "{args:?} advanced it again");
    }
}

#[test]
fn a_bulk_retry_closes_a_task_that_no_longer_recurs() {
    let pt = blocked_daily();
    assert!(!pt.run(BULK_DAILY).status.success(), "PT-1 is blocked");
    pt.ok_as("other", &["done", "PT-2"]);
    // What undoing a merge leaves of a rule the merge had brought.
    sql(&pt, "DELETE FROM pt_recurrence");
    sql(&pt, "UPDATE tasks SET deadline=NULL WHERE pt_id='PT-1'");
    pt.ok(BULK_DAILY);
    assert_eq!(pt.json(&["show", "PT-1"])["status"], "done");
}

#[test]
fn a_replayed_bulk_repairs_the_scores_but_a_preview_does_not() {
    let pt = setup();
    let bulk = [
        "--idempotency-key",
        "p",
        "bulk",
        "search: a",
        "--set-priority",
        "5",
    ];
    pt.ok(&bulk);
    // The first run died after its last write, before the rescore.
    sql(&pt, "UPDATE tasks SET priority_score=0");
    let unscored = || sql(&pt, "UPDATE tasks SET title=title WHERE priority_score=0");
    pt.ok(&[&bulk[..], &["--dry-run"]].concat());
    assert_eq!(unscored(), 2);
    pt.ok(&bulk);
    assert_eq!(unscored(), 0);
}

#[test]
fn keyed_bulk_retry_completes_the_selected_occurrence_once() {
    let pt = blocked_daily();
    pt.ok(&["add", "Daily sweep every day", "--deadline", "2099-01-01"]);
    // PT-3 advances under the key; PT-1 is blocked.
    assert!(!pt.run(BULK_DAILY).status.success());
    assert_eq!(deadline(&pt, "PT-3"), "2099-01-02");
    pt.ok_as("other", &["done", "PT-2"]);
    let preview = pt.ok(&[BULK_DAILY, &["--dry-run"]].concat());
    let count = "replay: 1 left of the 2 first matched by";
    assert!(preview.contains(count), "{preview}");
    let retry = pt.json(BULK_DAILY);
    assert_eq!(ids(&retry), ["PT-1"], "only what was left: {retry}");
    assert_eq!(retry["selected"], 2);
    pt.ok(BULK_DAILY);
    assert_eq!(deadline(&pt, "PT-1"), "2099-01-02");
    assert_eq!(deadline(&pt, "PT-3"), "2099-01-02");
}

fn ids(report: &serde_json::Value) -> Vec<&str> {
    let matched = report["matched"].as_array().unwrap();
    matched
        .iter()
        .map(|t| t["pt_id"].as_str().unwrap())
        .collect()
}

#[test]
fn a_manifest_from_before_occurrences_still_replays() {
    let pt = blocked_daily();
    pt.ok(&["add", "--raw", "one-off"]); // PT-3
    let done = ["--idempotency-key", "k", "done", "PT-1", "PT-3"];
    assert!(!pt.run(BULK_DAILY).status.success());
    assert!(!pt.run(&done).status.success());
    for path in ["$.occurrences", "$.targets[0].deadline"] {
        let strip = format!(
            "UPDATE pt_event_log SET payload=json_remove(payload,'{path}')
             WHERE event_type LIKE 'command.%' AND json_type(payload,'{path}') IS NOT NULL"
        );
        assert_eq!(sql(&pt, &strip), 1, "{path}");
    }
    pt.ok_as("other", &["done", "PT-2"]);
    pt.ok(BULK_DAILY);
    assert_eq!(deadline(&pt, "PT-1"), "2099-01-02");
    pt.ok(&done);
    assert_eq!(pt.json(&["show", "PT-3"])["status"], "done");
}

#[test]
fn keyed_bulk_retry_still_closes_a_one_off_whose_deadline_was_edited() {
    let pt = Pt::new();
    pt.ok(&["add", "--raw", "one-off"]);
    pt.ok(&["edit", "PT-1", "--deadline", "2099-01-01"]);
    pt.ok(&["add", "--raw", "prereq"]);
    pt.ok(&["depend", "PT-1", "--on", "PT-2"]);
    assert!(!pt.run(BULK_DAILY).status.success());
    pt.ok_as("other", &["done", "PT-2"]);
    pt.ok_as("other", &["edit", "PT-1", "--deadline", "2099-03-01"]);
    pt.ok(BULK_DAILY);
    assert_eq!(pt.json(&["show", "PT-1"])["status"], "done");
}

#[test]
fn keyed_retries_survive_a_deadline_that_is_not_a_date() {
    // `every!` counts from the completion, so a legacy free-text deadline is
    // still completable; pinning it must not become a parse error.
    for args in [
        &["--idempotency-key", "k", "bulk", "search: legacy", "--done"][..],
        &["--idempotency-key", "k", "done", "PT-1", "PT-3"],
    ] {
        let pt = Pt::new();
        let sweep = "legacy sweep every! 5 days";
        pt.ok(&["add", sweep, "--deadline", "2099-01-01"]);
        pt.ok(&["add", "--raw", "prereq"]);
        pt.ok(&["add", "--raw", "legacy one-off"]);
        pt.ok(&["depend", "PT-1", "--on", "PT-2"]);
        let junk = "UPDATE tasks SET deadline='whenever' WHERE pt_id IN ('PT-1','PT-3')";
        assert_eq!(sql(&pt, junk), 2);
        assert!(!pt.run(args).status.success(), "PT-1 is blocked");
        assert_eq!(pt.json(&["show", "PT-3"])["status"], "done");
        pt.ok_as("other", &["done", "PT-2"]);
        pt.ok(args);
        let moved = deadline(&pt, "PT-1");
        assert_ne!(moved, "whenever");
        pt.ok(args);
        assert_eq!(deadline(&pt, "PT-1"), moved);
    }
}

#[test]
fn a_moved_occurrence_does_not_stop_a_dismiss_or_a_priority() {
    for (action, field, want) in [
        (&["--dismiss"][..], "status", serde_json::json!("dismissed")),
        (&["--set-priority", "5"], "priority", serde_json::json!(5)),
    ] {
        let pt = blocked_daily();
        let filter = "due before: 2099-01-02";
        let bulk = [&["--idempotency-key", "k", "bulk", filter][..], action].concat();
        // A run killed between journaling its selection and applying it.
        pt.ok(&bulk);
        sql(&pt, "DELETE FROM pt_event_log WHERE uuid LIKE 'k:%'");
        let undo = "UPDATE tasks SET status='pending', status_v2='todo', priority=2";
        sql(&pt, &format!("{undo} WHERE pt_id='PT-1'"));
        pt.ok_as("other", &["done", "PT-2"]);
        pt.ok_as("other", &["done", "PT-1"]);
        pt.ok(&bulk);
        assert_eq!(pt.json(&["show", "PT-1"])[field], want);
    }
}

#[test]
fn keyed_multi_done_retry_refuses_the_next_occurrence() {
    let pt = blocked_daily();
    pt.ok(&["add", "Daily sweep every day", "--deadline", "2099-01-01"]);
    let args = ["--idempotency-key", "k", "done", "PT-1", "PT-3"];
    assert!(!pt.run(&args).status.success(), "PT-1 is blocked");
    pt.ok_as("other", &["done", "PT-2"]);
    pt.ok_as("other", &["done", "PT-1"]);
    let (ok, retry) = report(&pt, &args);
    assert!(!ok, "PT-1's occurrence is gone: {retry}");
    let error = retry[0]["error"].as_str().unwrap();
    assert!(error.contains(" changed since it was read: "), "{error}");
    assert_eq!(retry[1]["outcome"], "replayed");
    assert_eq!(deadline(&pt, "PT-1"), "2099-01-02");
    assert_eq!(deadline(&pt, "PT-3"), "2099-01-02");
}

#[test]
fn keyed_multi_done_retry_after_a_target_was_deleted() {
    let pt = setup();
    pt.ok(&["add", "--raw", "prerequisite"]);
    pt.ok(&["depend", "PT-2", "--on", "PT-3"]);
    let args = ["--idempotency-key", "batch1", "done", "alpha", "bravo"];
    assert!(!pt.run(&args).status.success(), "PT-2 is blocked");
    // Closed by this key, then deleted: still a replay.
    pt.ok(&["rm", "-y", "PT-1"]);
    let (ok, retry) = report(&pt, &args);
    assert!(!ok);
    assert_eq!(retry[0]["outcome"], "replayed", "{retry}");
    // Deleted before this key closed it: a failure that names the task.
    pt.ok(&["rm", "-y", "PT-2"]);
    let (ok, retry) = report(&pt, &args);
    assert!(!ok);
    assert_eq!(retry[0]["outcome"], "replayed", "{retry}");
    let error = retry[1]["error"].as_str().unwrap();
    assert!(error.starts_with("no task with uuid "), "{error}");
}

/// `--dry-run` on a used key previews what the same command will do, not
/// what the filter matches now.
#[test]
fn keyed_bulk_dry_run_previews_the_replayed_selection() {
    for note in [&[][..], &["-m", "sweep"][..]] {
        let pt = Pt::new();
        pt.ok(&["add", "--raw", "blocked batchtag"]); // PT-1
        pt.ok(&["add", "--raw", "prereq"]); // PT-2
        pt.ok(&["depend", "PT-1", "--on", "PT-2"]);
        let filter = "search: batchtag";
        let bulk = [
            &["--idempotency-key", "N", "bulk", filter, "--done"][..],
            note,
        ]
        .concat();
        let preview = [&bulk[..], &["--dry-run"]].concat();

        // Under a fresh key: the live filter, and the key stays free.
        let first = pt.json(&preview);
        assert_eq!(ids(&first), ["PT-1"]);
        assert_eq!(first.get("outcome"), None, "{first}");
        let (ok, run) = report(&pt, &bulk);
        assert!(!ok, "PT-1 is blocked");
        assert_eq!(run.get("outcome"), None, "the preview bound the key: {run}");

        pt.ok(&["edit", "PT-1", "--title", "keep open, owner on leave"]);
        pt.ok(&["done", "PT-2"]);
        pt.ok(&["add", "--raw", "new arrival batchtag"]); // PT-3
        let dry = pt.json(&preview);
        assert_eq!((ids(&dry), &dry["dry_run"]), (vec!["PT-1"], &true.into()));
        assert_eq!(pt.json(&["show", "PT-1"])["status"], "todo");
        assert_eq!(ids(&pt.json(&bulk)), ids(&dry));
        assert_eq!(pt.json(&["show", "PT-1"])["status"], "done");
        assert_eq!(pt.json(&["show", "PT-3"])["status"], "todo");
        assert_eq!(ids(&pt.json(&preview)), [""; 0]);

        // The preview refuses what the command would refuse.
        let other = ["--idempotency-key", "N", "bulk", "search: new", "--done"];
        assert!(
            !pt.run(&[&other[..], &["--dry-run"]].concat())
                .status
                .success()
        );
    }
}

#[test]
fn a_priority_bulk_retry_lists_only_what_it_still_changes() {
    let pt = setup();
    let filter = "search: a";
    let bulk = [
        "--idempotency-key",
        "p",
        "bulk",
        filter,
        "--set-priority",
        "4",
    ];
    assert_eq!(ids(&pt.json(&bulk)).len(), 2);
    pt.ok(&["priority", "PT-1", "1"]);
    // Both tasks still match and are open, but this key already set them.
    let retry = pt.json(&bulk);
    assert_eq!(retry["matched"], serde_json::json!([]), "{retry}");
    assert_eq!(retry["selected"], 2);
    assert_eq!(pt.json(&["show", "PT-1"])["priority"], 1);
}
