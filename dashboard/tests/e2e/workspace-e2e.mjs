// Run with node dashboard/tests/e2e/workspace-e2e.mjs and @playwright/test.
// All responses are local fixtures, including the simulated refresh.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { chromium } from '@playwright/test';

const shell = readFileSync(new URL('../../www/index.html', import.meta.url), 'utf8');
const tasks = [
  ['PT-1', 'Renew contract', 5, 'mgmt', '2026-12-03', -8],
  ['PT-2', 'Review invoice', 4, 'mgmt', '2026-12-11', 0],
  ['PT-3', 'Fix server', 3, 'eng', null, null],
  ['PT-4', 'Check logs', 2, 'eng', '2026-12-18', 7],
].map(([pt_id,title,priority,domain,deadline_date,days_until],i)=>({
  id:'uuid-'+i, pt_id,title,priority,labels:['domain:'+domain],deadline_date,days_until,
  age_days:i,priority_score:1-i/10,created_at:'2026-11-0'+(i+1),status:'pending',
}));
const browser=await chromium.launch();
try {
  for (const width of [1440,390]) {
    const page=await browser.newPage({viewport:{width,height:850}});
    page.setDefaultTimeout(4000);
    const errors=[];
    page.on('pageerror',e=>errors.push(e.message));
    let rows=tasks.slice();
    await page.addInitScript(()=>{
      localStorage.setItem('ptask-theme','exec');
      window.EventSource=class extends EventTarget {
        constructor(){super();window.stream=this;}
      };
    });
    await page.route('**/*',route=>{
      const request=route.request();
      const path=new URL(request.url()).pathname;
      if(request.method()!=='GET') {
        errors.push('Unexpected write to '+path);
        return route.abort();
      }
      if(path==='/') return route.fulfill({contentType:'text/html',body:shell});
      if(path==='/api/stats') return route.fulfill({json:{
        generated_at:'2026-12-11T12:00:00Z',version:'test',
        throughput:[{day:'2026-12-11',n:2},{day:'2026-12-01',n:5}],
      }});
      if(path==='/api/closed') return route.fulfill({json:{tasks:[]}});
      if(path==='/api/tasks') return route.fulfill({json:{tasks:rows,total:rows.length}});
      return route.fulfill({json:{}});
    });
    await page.goto('https://ptask.test/');
    const ids=()=>page.locator('#crit .ccard').evaluateAll(cards=>cards.map(c=>c.dataset.id));
    const nav=async view=>{
      if(width<=640){
        const tab=page.locator('#tabbar [data-v="'+view+'"]');
        if(await tab.count()) return tab.click();
        await page.click('#tab-more');
      }else if(width<=1000) await page.click('#menu');
      await page.click('#nav [data-v="'+view+'"]');
    };
    await page.waitForSelector('#crit .ccard');
    assert.equal(await page.locator('#themes,[data-theme],[data-t]').count(),0);
    assert.equal(await page.textContent('.tally b'),'2');
    await page.selectOption('#period','14');
    assert.equal(await page.textContent('.tally b'),'7');
    await page.selectOption('#sort','deadline');
    assert.deepEqual(await ids(),['PT-1','PT-2','PT-4','PT-3']);
    await page.click('[data-filter=due]');
    assert.deepEqual(await ids(),['PT-2','PT-4']);
    await page.click('[data-filter=over]');
    assert.deepEqual(await ids(),['PT-1']);
    await page.click('[data-filter=all]');
    await page.keyboard.press('/');
    await page.keyboard.type('server');
    assert.deepEqual(await ids(),['PT-3']);
    await page.keyboard.press('Enter');
    assert.equal(await page.getAttribute('#crit .sel','data-id'),'PT-3');
    await page.keyboard.press('/');
    await page.keyboard.press('Escape');
    await page.keyboard.press('x');
    assert.equal(await page.locator('.sel').count(),0);
    assert.equal(await page.isVisible('#confirm'),false);
    await page.keyboard.press('j');
    await page.keyboard.press('j');
    assert.equal(await page.getAttribute('#crit .sel','data-id'),'PT-2');
    const refresh=async()=>{
      await page.evaluate(()=>window.stream.dispatchEvent(new Event('change')));
      await page.waitForFunction(n=>document.querySelectorAll('#crit .ccard').length===n,rows.length);
    };
    rows=rows.slice(1);
    await refresh();
    assert.equal(await page.getAttribute('#crit .sel','data-id'),'PT-2');
    rows=rows.slice(1);
    await refresh();
    await page.keyboard.press('d');
    assert.equal(await page.locator('#crit .sel').count(),0);
    if(width<=640){
      await nav('tasks');
      assert.equal(await page.getAttribute('#tabbar [aria-current=page]','data-v'),'tasks');
      await page.click('#tabbar #cap-type');
      await page.click('#c-cancel');
      await page.click('#domains [data-d=eng]');
      await page.click('#domains [data-d=all]');
      await page.click('#tab-more');
      await page.click('#collapse');
      assert.equal(await page.isVisible('#sidebar'),false);
    }
    await nav('lanes');
    if(width<1000) await page.click('.lane-tabs [data-p="2"]');
    await page.keyboard.press('j');
    assert.equal(await page.locator('.sel:visible').count(),1);
    await nav('recent');
    await page.keyboard.press('x');
    await nav('crit');
    await page.locator('#crit .more').first().click();
    await page.click('[data-item=edit]');
    assert.equal(await page.inputValue('#c-title'),'Fix server');
    await page.click('#c-cancel');
    assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth),width);
    assert.deepEqual(errors,[]);
    console.log('Workspace checks passed at',width);
    await page.close();
  }
} finally {
  await browser.close();
}
