// The drawer's Notes trail is rendered from journal events. pt serve sends each
// event's payload as a JSON string and the sidecar as an object; both must work,
// and a note is untrusted text. These checks run the shipped renderNotes()
// without a DOM; the browser half lives in tests/e2e/notes-e2e.mjs.
//
// The second half runs the shipped mark-done code the same way: which
// occurrence of a recurring task a close names, and what a refusal leaves.

import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const shell = readFileSync(new URL("../www/index.html", import.meta.url), "utf8");

function load() {
  const esc = shell.match(/const esc=s=>[^\n]*\n/);
  const body = shell.match(/const NOTE_KIND=[\s\S]*?\nfunction renderNotes\(events\)\{[\s\S]*?\n\}\n/);
  assert.ok(esc && body, "esc and renderNotes are present in index.html");
  return new Function(`${esc[0]}${body[0]}; return renderNotes;`)();
}

const ev = (event_type, payload, actor = "hal", ts = "2026-10-09T15:59:00+01:00") => ({ event_type, payload, actor, ts });

test("notes render from string payloads (pt serve) and object payloads (sidecar)", () => {
  const renderNotes = load();
  const html = renderNotes([
    ev("task.completed", JSON.stringify({ note: "CI green on abc123" }), "shell"),
    ev("task.noted", { note: "rails arrived" }),
    ev("task.created", { title: "no note here" }),
    ev("task.updated", "not json"),
  ]);
  assert.match(html, /CI green on abc123/);
  assert.match(html, /rails arrived/);
  assert.match(html, /<span class="kind">done<\/span>/, "a closing note is labelled with its close");
  assert.doesNotMatch(html, /no note here/);
  assert.equal((html.match(/class="dnote"/g) || []).length, 2);
});

test("a note is text, never markup", () => {
  const renderNotes = load();
  const html = renderNotes([ev("task.noted", { note: '<img src=x onerror="alert(1)">' }, '<b>x</b>')]);
  assert.doesNotMatch(html, /<img/);
  assert.doesNotMatch(html, /<b>x<\/b>/);
  assert.match(html, /&lt;img src=x onerror=&quot;alert\(1\)&quot;&gt;/);
});

test("no notes is a designed empty state", () => {
  assert.match(load()([ev("task.created", "{}")]), /no notes yet/);
});

test("the done dialog and the drawer carry their note fields", () => {
  assert.match(shell, /<textarea id="confirm-note"[^>]*maxlength="4000"/);
  assert.match(shell, /<label for="confirm-note">/);
  assert.match(shell, /<form class="dnote-form" id="d-note-form">/);
  assert.match(shell, /\/note',\{method:'POST'/);
});

const row = (deadline, id = "PT-1") => ({ id: `uuid-${id}`, pt_id: id, title: "Daily report", deadline });

/* The page's own done dialog, x shortcut, popup close and board load over a
   fake server: `answers` is what each POST gets in turn, `board` the rows a
   load finds. An answer may be a function, so a test can act mid-request. */
function cockpit(board, answers = []) {
  const fn = (name) => {
    const m = shell.match(new RegExp(`\\n(?:async )?function ${name}\\([^)]*\\)\\{[\\s\\S]*?\\n\\}\\n`));
    assert.ok(m, `${name} is in index.html`);
    return m[0];
  };
  const pins = shell.match(/\n  _taskDeadline=Object\.fromEntries\([^\n]*\n/);
  const sse = shell.match(/_es\.addEventListener\('change',([^\n]*)\);\n/);
  assert.ok(pins && sse, "renderAll fills _taskDeadline and the stream has a change handler");
  const nodes = {}, posts = [], toasts = [];
  const el = () => ({ value: "", textContent: "", hidden: true, disabled: false, readOnly: false, focus() {}, classList: { add() {}, remove() {} } });
  const $ = (sel) => (nodes[sel] ||= el());
  const state = { board, loads: 0, posts, toasts, $, timers: [] };
  const api = async (path) => {
    if (path === "/api/stats") state.loads += 1;
    return { tasks: path.includes("status=pending") ? state.board : [], total: state.board.length };
  };
  const fetch = async (url, init) => {
    posts.push([url.replace("/api/tasks/", ""), JSON.parse(init.body)]);
    let answer = answers.shift() ?? { status: 200, ok: true };
    if (typeof answer === "function") answer = await answer();
    if (answer instanceof Error) throw answer;
    return { status: answer.status, json: async () => answer };
  };
  Object.assign(state, new Function("$", "api", "fetch", "toast", "setTimeout", `
    let _popupOpen=false,_loadSkipped=false,_taskTitle={},_taskDeadline={},_pmId=null,_pmCur=null;
    let _editId=null,_editInitial=null,_composeSession=0,_lastGood=null,first=true;
    let _pendingTotal,_lastStats,_pendingAll=[],_addedAll,_closedAll,_recentAll;
    const rememberInvoker=()=>{},restoreInvoker=()=>{},loadApprovals=()=>{};
    const renderAll=()=>{${pins[0]}};
    ${["seenOccurrence", "markDone", "act", "closePopups", "confirmDone", "load"].map(fn).join("")}
    return {act,closePopups,confirmDone,load,change:${sse[1]}};`)($, api, fetch, (m) => toasts.push(m), (f) => state.timers.push(f)));
  state.tick = () => state.timers.splice(0).forEach((f) => f());
  state.ok = () => $("#confirm-ok").onclick();
  state.open = () => !$("#confirm").hidden;
  return state;
}
const settle = () => new Promise((done) => setImmediate(done));
const stale = (due) => ({ status: 422, ok: false, message: `PT-1 changed since it was read: the occurrence is now due ${due}` });

test("the dialog closes the occurrence it was opened on, not one a refresh brings in behind it", async () => {
  const c = cockpit([row("2099-01-01")], [stale("2099-01-02")]);
  await c.load();
  c.confirmDone("PT-1");
  c.board = [row("2099-01-02")];
  await c.load(true); // another action's reload, or one already in flight
  await c.ok();
  assert.deepEqual(c.posts, [["PT-1/done", { expected_deadline: "2099-01-01" }]]);
});

test("evidence and the occurrence travel together, and no deadline is named as such", async () => {
  const c = cockpit([row(null)]);
  await c.load();
  c.confirmDone("PT-1");
  c.$("#confirm-note").value = " CI green ";
  await c.ok();
  assert.deepEqual(c.posts, [["PT-1/done", { note: "CI green", expected_deadline: "" }]]);
  assert.equal(c.open(), false);
  assert.deepEqual(c.toasts, ["✓ PT-1 done · evidence noted"]);
});

test("a refused close keeps the dialog and the evidence, and a retry names the new occurrence", async () => {
  const refusal = stale("2099-01-02"); // as the sidecar relays it
  refusal.message = `2026-12-21 WARN odd config\n  ✖ ERROR   PT-1: ${refusal.message}\n  ✖ ERROR   1 of 1 task(s) not completed`;
  const c = cockpit([row("2099-01-01")], [refusal]);
  await c.load();
  c.confirmDone("PT-1");
  c.$("#confirm-note").value = "restic check: 0 errors";
  c.board = [row("2099-01-02")];
  await c.ok();
  assert.equal(c.open(), true);
  assert.equal(c.$("#confirm-note").value, "restic check: 0 errors");
  assert.equal(c.$("#confirm-err").hidden, false);
  assert.equal(c.$("#confirm-err").textContent, "PT-1: PT-1 changed since it was read: " +
    "the occurrence is now due 2099-01-02. Mark done again closes the one due 2099-01-02.");
  assert.equal(c.loads, 2, "the board catches up although the dialog is open");
  await c.ok();
  assert.deepEqual(c.posts[1][1], { note: "restic check: 0 errors", expected_deadline: "2099-01-02" });
  assert.equal(c.open(), false);
});

test("a dialog opens clean and ready whatever the last one left", async () => {
  const c = cockpit([row("2099-01-01"), row("2099-03-01", "PT-2")], [stale("2099-01-02")]);
  const fresh = () => ["#confirm-note", "#confirm-err", "#confirm-ok"].map((s) => c.$(s)).map((n) => [n.value, n.disabled, n.readOnly]);
  await c.load();
  c.confirmDone("PT-1");
  const first = fresh();
  c.$("#confirm-note").value = "for PT-1";
  await c.ok(); // refused
  c.closePopups();
  c.confirmDone("PT-2");
  assert.deepEqual([fresh(), c.$("#confirm-err").hidden], [first, true]);
  await c.ok(); // closed
  c.confirmDone("PT-1");
  assert.deepEqual([fresh(), c.$("#confirm-err").hidden], [first, true]);
});

// A close may have landed although it was answered with an error, or not at
// all: only pt's own "changed since it was read" moves the dialog on.
for (const [what, answer] of [
  ["a lost reply", new Error("Failed to fetch")],
  ["a timeout", { status: 500, ok: false, message: "pt did not answer within 20 s" }],
  ["another 422", { status: 422, ok: false, message: "sqlite: database is locked" }],
]) {
  test(`after ${what} a retry names the same occurrence`, async () => {
    const c = cockpit([row("2099-01-01")], [answer, stale("2099-01-02")]);
    await c.load();
    c.confirmDone("PT-1");
    c.board = [row("2099-01-02")]; // it had landed
    await c.ok();
    await settle();
    assert.match(c.$("#confirm-err").textContent, /Failed to fetch|did not answer|locked/);
    await c.ok();
    assert.deepEqual(c.posts.map((p) => p[1].expected_deadline), ["2099-01-01", "2099-01-01"]);
  });
}

test("the dialog cannot be sent twice or edited while the close is running", async () => {
  let during;
  const state = (c) => [c.$("#confirm-ok").disabled, c.$("#confirm-note").readOnly];
  const c = cockpit([row("2099-01-01")], [() => {
    during = state(c);
    return { status: 409, ok: false, message: "PT-1 is blocked by open task(s): PT-2" };
  }]);
  await c.load();
  c.confirmDone("PT-1");
  await c.ok();
  assert.deepEqual(during, [true, true]);
  assert.deepEqual(state(c), [false, false], "after a refusal it can be tried again");
});

for (const [reply, toast] of [[stale("2099-01-02"), /^✗ PT-1 changed/], [{ status: 200, ok: true }, /^✓ PT-1 done/]]) {
  test(`a ${reply.status} that arrives after Cancel leaves the next dialog alone`, async () => {
    const c = cockpit([row("2099-01-01"), row("2099-03-01", "PT-2")], [() => {
      c.closePopups();
      c.confirmDone("PT-2");
      c.$("#confirm-note").value = "for PT-2";
      return reply;
    }]);
    await c.load();
    c.confirmDone("PT-1");
    await c.ok();
    assert.equal(c.open(), true);
    assert.deepEqual([c.$("#confirm-note").value, c.$("#confirm-err").hidden], ["for PT-2", true]);
    assert.match(c.toasts[0], toast);
    assert.equal(c.loads, 1, "the board stays put behind the second dialog");
    await c.ok();
    assert.deepEqual(c.posts[1], ["PT-2/done", { note: "for PT-2", expected_deadline: "2099-03-01" }]);
  });
}

test("the x shortcut names the occurrence too, and a refusal reloads the board", async () => {
  const c = cockpit([row("2099-01-01")], [stale("2099-01-02")]);
  await c.load();
  c.board = [row("2099-01-02")];
  await c.act("PT-1", "done");
  await settle();
  await c.act("PT-1", "done");
  await c.act("PT-1", "snooze", { days: 3 });
  await c.act("PT-9", "done"); // never on the board
  assert.deepEqual(c.posts.map((p) => p[1]), [
    { expected_deadline: "2099-01-01" }, { expected_deadline: "2099-01-02" }, { days: 3 }, {},
  ]);
});

test("a change that arrives while a popup is open is caught up once it has closed", async () => {
  const c = cockpit([row("2099-01-01")]);
  await c.load();
  c.confirmDone("PT-1");
  c.change();
  c.closePopups();
  assert.equal(c.loads, 1, "not under the click that closed it");
  c.confirmDone("PT-1");
  c.tick();
  assert.equal(c.loads, 1, "nor behind the next popup");
  c.closePopups();
  c.tick();
  assert.equal(c.loads, 2);
  c.confirmDone("PT-1");
  c.closePopups();
  c.tick();
  assert.equal(c.loads, 2, "nothing missed, nothing to load");
  c.change();
  assert.equal(c.loads, 3);
});

test("a load that finds a popup open when it lands waits for it to close", async () => {
  const c = cockpit([row("2099-01-01")]);
  await c.load();
  c.board = [row("2099-01-02")];
  const landing = c.load();
  c.confirmDone("PT-1");
  await landing;
  await c.act("PT-1", "done");
  assert.equal(c.posts[0][1].expected_deadline, "2099-01-01", "the board was not replaced");
});
