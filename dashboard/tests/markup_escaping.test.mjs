// Security regression tests: task IDs, deadline strings, priorities and
// rememberInvoker selectors in index.html must never inject raw HTML or break
// CSS selector queries.
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const shell = readFileSync(new URL("../www/index.html", import.meta.url), "utf8");

function extract(re, label) {
  const m = shell.match(re);
  assert.ok(m, `${label} not found in index.html`);
  return m[0];
}

function loadRenderers() {
  const esc = extract(/const esc=s=>[^\n]*\n/, "esc");
  const ptrigger = extract(/\nfunction ptrigger\(t\)\{[\s\S]*?\n\}\n/, "ptrigger");
  const renderRecent = extract(/\nfunction renderRecent\([\s\S]*?\n\}\n/, "renderRecent");
  const renderLanes = extract(/\nfunction renderLanes\([\s\S]*?\n\}\n/, "renderLanes");
  const renderTimeline = extract(/\nfunction renderTimeline\([\s\S]*?\n\}\n/, "renderTimeline");
  const renderReview = extract(/\nfunction renderReview\([\s\S]*?\n\}\n/, "renderReview");

  const code = `
    ${esc}
    const PNAME={5:"Critical",4:"High",3:"Medium",2:"Low",1:"Trivial"};
    const PCOL={5:"#e55",4:"#f90",3:"#fc0",2:"#6af",1:"#889"};
    const icon=n=>'<svg class="ic" data-icon="'+n+'"></svg>';
    const originTag=()=>'';
    const domainTag=()=>'';
    const dueChip=()=>'';
    const relTime=s=>String(s||'');
    const inDom=()=>'';
    const loadedScope=()=>'';
    const isPhone=()=>false;
    let _lane='5', _laneScroll={}, _tasks=[], _recentMode='open', _domain='all';
    const nodes={};
    const $=sel=>(nodes[sel] ||= {innerHTML:'',textContent:'',scrollTop:0,dataset:{}});
    const $$=()=>[]; const document={documentElement:{dataset:{}},body:{dataset:{}}};
    ${ptrigger}
    ${renderRecent}
    ${renderLanes}
    ${renderTimeline}
    ${renderReview}
    return {
      esc, ptrigger,
      recent(tasks){ renderRecent(tasks); return nodes['#recent'].innerHTML; },
      lanes(tasks){ renderLanes(tasks); return nodes['#lanes'].innerHTML; },
      timeline(tasks){ renderTimeline(tasks); return nodes['#tltrack'].innerHTML; },
      review(tasks){ _tasks=tasks; renderReview(); return nodes['#review-list'].innerHTML; },
    };
  `;
  return new Function(code)();
}

const EVIL_ID = '"><img src=x onerror=alert(1)>';
const EVIL_DEADLINE = '2026-10-05"><svg onload=alert(1)>';

test("ptrigger escapes task id and tolerates out-of-range priority", () => {
  const { ptrigger } = loadRenderers();
  const html = ptrigger({ id: EVIL_ID, pt_id: null, priority: 99 });
  assert.doesNotMatch(html, /<img\b/i, `unescaped HTML in ptrigger: ${html}`);
  assert.match(html, /data-id="&quot;&gt;&lt;img src=x onerror=alert\(1\)&gt;"/, `data-id not escaped in ptrigger: ${html}`);
});

test("renderRecent, renderLanes, renderReview escape data-id and data-uuid", () => {
  const { recent, lanes, review } = loadRenderers();
  const task = {
    id: EVIL_ID,
    pt_id: null,
    title: "Normal title",
    priority: 5,
    priority_score: 0.9,
    status: "pending",
    created_at: "2026-10-05T12:00:00Z",
    age_days: 3,
  };
  for (const [name, html] of [
    ["renderRecent", recent([task])],
    ["renderLanes", lanes([task])],
    ["renderReview", review([task])],
  ]) {
    assert.doesNotMatch(html, /<img\b/i, `unescaped HTML in ${name}: ${html}`);
    assert.match(html, /data-uuid="&quot;&gt;&lt;img src=x onerror=alert\(1\)&gt;"/, `data-uuid not escaped in ${name}: ${html}`);
  }
});

test("renderTimeline escapes data-uuid and deadline_date", () => {
  const { timeline } = loadRenderers();
  const html = timeline([
    {
      id: EVIL_ID,
      title: "Dated task",
      priority: 5,
      days_until: 2,
      deadline_date: EVIL_DEADLINE,
    },
  ]);
  assert.doesNotMatch(html, /<img\b|<svg\b/i, `unescaped HTML in renderTimeline: ${html}`);
  assert.match(html, /data-uuid="&quot;&gt;&lt;img src=x onerror=alert\(1\)&gt;"/, `data-uuid not escaped in renderTimeline: ${html}`);
  assert.match(html, /2026-10-05&quot;&gt;&lt;svg onload=alert\(1\)&gt;/, `deadline_date not escaped in renderTimeline: ${html}`);
});

test("rememberInvoker selectors escape dynamic id/uuid with CSS.escape", () => {
  const calls = [...shell.matchAll(/rememberInvoker\(([^)]+)\)/g)].map((m) => m[1]);
  assert.ok(calls.length >= 5, "expected rememberInvoker calls in index.html");
  for (const arg of calls) {
    if (arg.includes("${")) {
      assert.match(
        arg,
        /CSS\.escape|cssEsc/,
        `rememberInvoker(${arg}) interpolates an unescaped selector value`,
      );
    }
  }
});
