// Locator error messages must say whether nothing or too much matched, and a
// miss must list the nearest names the page actually has. Needs jsdom:
// NODE_PATH=<dir>/node_modules node --test crates/dozer-browser-use/tests/locator-smoke.cjs
const {JSDOM} = require('jsdom');
const {readFileSync} = require('node:fs');
const {join} = require('node:path');
const assert = require('node:assert/strict');
const test = require('node:test');
const helpers = readFileSync(join(__dirname, '../src/element_v2.js'), 'utf8');
const source = readFileSync(join(__dirname, '../src/locator_v2.js'), 'utf8');

// Mirrors `locate::locator_script_for`: the shared element taxonomy is declared
// in the same scope as the entry function.
const wrapped = `(function () {\n${helpers}\nreturn (${source})(arguments[0], '', null);\n})`;

function locate(locator, html = '<button>Go</button><button>Go</button>') {
  const {window} = new JSDOM(html, {runScripts: 'outside-only'});
  Object.defineProperty(window.HTMLElement.prototype, 'innerText', {get() { return this.textContent; }});
  window.HTMLElement.prototype.getBoundingClientRect = () => ({width: 100, height: 20});
  window.HTMLElement.prototype.scrollIntoView = () => {};
  try {
    return window.eval(wrapped)(locator);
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

// The rating-system menu that motivated this: `<a>` without href, labels with a
// leading space, and the same label twice.
const tabs = `<ul class="tabs">
  <li><a> 模型指标</a></li>
  <li><a> 财务分析</a></li>
  <li><a> 财务分析</a></li>
  <li><a> 项目总览</a></li>
</ul><button>Save</button>`;

test('href-less anchors are links and leading whitespace is not part of the name', () => {
  for (const locator of [
    {kind: 'text', text: '模型指标'},
    {kind: 'text', text: '模型指标', exact: true},
    {kind: 'role_name', role: 'link', name: '模型指标'},
  ]) {
    const result = locate(locator, tabs);
    assert.equal(result.ok, true, JSON.stringify(locator) + ' -> ' + result.message);
    assert.equal(result.role, 'link');
    assert.equal(result.name, '模型指标');
  }
});

test('a name that appears twice is ambiguous, not a silent first-match click', () => {
  const result = locate({kind: 'role_name', role: 'link', name: '财务分析'}, tabs);
  assert.equal(result.code, 'ambiguous_target');
  assert.match(result.message, /matched 2 elements/);
});

test('exact is case-sensitive equality on the normalized name', () => {
  // Non-exact stays a case-sensitive substring, as before: normalization only
  // removes whitespace noise, it does not fold case.
  assert.equal(locate({kind: 'role_name', role: 'button', name: 'Sav'}, tabs).ok, true);
  assert.equal(locate({kind: 'role_name', role: 'button', name: 'save'}, tabs).code, 'not_found');
  const exact = locate({kind: 'role_name', role: 'button', name: 'Sav', exact: true}, tabs);
  assert.equal(exact.code, 'not_found');
  assert.match(exact.message, /closest: button "Save"/);
});
