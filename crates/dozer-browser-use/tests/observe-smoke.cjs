// The observation must see the same elements the locator can click: the shared
// element taxonomy (element_v2.js) is injected into both scripts. Needs jsdom:
// NODE_PATH=<dir>/node_modules node --test crates/dozer-browser-use/tests/observe-smoke.cjs
const {JSDOM} = require('jsdom');
const {readFileSync} = require('node:fs');
const {join} = require('node:path');
const assert = require('node:assert/strict');
const test = require('node:test');
const helpers = readFileSync(join(__dirname, '../src/element_v2.js'), 'utf8');
const source = readFileSync(join(__dirname, '../src/observe_v2.js'), 'utf8');

// Mirrors `observe::observation_script`.
const wrapped = `(function () {\n${helpers}\nreturn (${source})(arguments[0], arguments[1]);\n})`;

function observe(html, limits = {observation_chars: 4000, observation_elements: 100}) {
  const {window} = new JSDOM(html, {runScripts: 'outside-only'});
  Object.defineProperty(window.HTMLElement.prototype, 'innerText', {get() { return this.textContent; }});
  window.HTMLElement.prototype.getBoundingClientRect = () => ({width: 100, height: 20});
  try {
    // The jsdom realm has its own Array/Object prototypes; compare plain JSON.
    return JSON.parse(JSON.stringify(window.eval(wrapped)(limits, 'snap-1')));
  } finally { window.close(); }
}

test('href-less tab anchors are observed as links with folded names', () => {
  const page = observe(`<ul><li><a> 模型指标</a></li><li><a> 财务分析</a></li></ul>`);
  const links = page.elements.filter(el => el.tag === 'a');
  assert.equal(links.length, 2, JSON.stringify(page.elements));
  assert.deepEqual(links.map(el => el.role), ['link', 'link']);
  assert.deepEqual(links.map(el => el.name), ['模型指标', '财务分析']);
  assert.equal(page.elements_total, 2);
});

// `visible_only` has to act before the cap: otherwise 100 hidden buttons at the
// top of the page use up the budget and visible ones further down are never
// returned, with no way to ask for them.
test('visible_only filters before the element cap', () => {
  const hidden = Array.from({length: 100}, (_, i) => `<button style="display:none">h${i}</button>`);
  const shown = Array.from({length: 150}, (_, i) => `<button>v${i}</button>`);
  const limits = {observation_chars: 4000, observation_elements: 200, visible_only: true};
  const page = observe(`<body>${hidden.join('')}${shown.join('')}</body>`, limits);
  assert.equal(page.elements.length, 150, `returned ${page.elements.length}`);
  assert.ok(page.elements.every(el => el.visible));
  assert.equal(page.elements_total, 150, 'total counts what was asked for');
  // Without the flag the old behaviour stays: first 200 in document order.
  const all = observe(`<body>${hidden.join('')}${shown.join('')}</body>`,
    {observation_chars: 4000, observation_elements: 200});
  assert.equal(all.elements.length, 200);
  assert.equal(all.elements_total, 250);
});
