// Locator error messages must say whether nothing or too much matched, and a
// miss must list the nearest names the page actually has. Needs jsdom:
// NODE_PATH=<dir>/node_modules node --test crates/dozer-browser-use/tests/locator-smoke.cjs
const {JSDOM} = require('jsdom');
const {readFileSync} = require('node:fs');
const {join} = require('node:path');
const assert = require('node:assert/strict');
const test = require('node:test');
const source = readFileSync(join(__dirname, '../src/locator_v2.js'), 'utf8');

function locate(locator, html = '<button>Go</button><button>Go</button>') {
  const {window} = new JSDOM(html, {runScripts: 'outside-only'});
  Object.defineProperty(window.HTMLElement.prototype, 'innerText', {get() { return this.textContent; }});
  window.HTMLElement.prototype.getBoundingClientRect = () => ({width: 100, height: 20});
  window.HTMLElement.prototype.scrollIntoView = () => {};
  try {
    return window.eval(`(${source})`)(locator, '', null);
  } finally { window.close(); }
}

const menu = `<nav>
  <a href="#finance">财务分析</a><a href="#overview">项目总览</a>
  <a href="#receivable">应收账款</a><a href="#metrics">财务指标</a>
  <a href="#contract">合同管理</a><a href="#budget">预算编制</a>
  <a href="#fund">资金计划</a><a href="#invoice">票据管理</a>
</nav>`;

for (const [kind, none, many] of [
  ['css', {kind: 'css', selector: '#absent'}, {kind: 'css', selector: 'button'}],
  ['text', {kind: 'text', text: 'absent'}, {kind: 'text', text: 'Go'}],
]) {
  test(`${kind} locator that matches nothing says so`, () => {
    const result = locate(none);
    assert.equal(result.code, 'not_found');
    assert.match(result.message, /^No element matched /);
  });
  test(`${kind} locator that matches several reports the count`, () => {
    const result = locate(many);
    assert.equal(result.code, 'ambiguous_target');
    assert.match(result.message, /matched 2 elements/);
  });
}

test('a missed name locator reports the locator and at most five candidates', () => {
  const result = locate({kind: 'role_name', role: 'link', name: '模型指标'}, menu);
  assert.equal(result.code, 'not_found');
  assert.match(result.message, /^No element matched role=link name="模型指标"; closest: /);
  const closest = result.message.split('; closest: ')[1].split(', ');
  assert.ok(closest.length >= 1 && closest.length <= 5, result.message);
  for (const item of closest) assert.match(item, /^link "/);
  // Ranked: the name sharing the most with the request comes first.
  assert.match(result.message, /财务/);
});
