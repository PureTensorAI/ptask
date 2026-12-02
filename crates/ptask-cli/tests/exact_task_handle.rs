mod common;
use common::Pt;

#[test]
fn mutation_by_uuid_never_treats_the_handle_as_title_text() {
    let pt = Pt::new();
    let real = pt.json(&["add", "first task"]);
    let id = real["id"].as_str().unwrap();
    pt.ok(&["add", "--raw", &format!("Reference to {id}")]);
    pt.ok(&["done", &id.to_uppercase()]);
    assert_eq!(pt.json(&["show", "PT-1"])["status"], "done");
    assert_ne!(pt.json(&["show", "PT-2"])["status"], "done");
    let absent = "ffffffff-ffff-ffff-ffff-ffffffffffff";
    pt.ok(&["add", "--raw", &format!("Reference to {absent}")]);
    assert!(!pt.run(&["done", absent]).status.success());
    assert_ne!(pt.json(&["show", "PT-3"])["status"], "done");
}
