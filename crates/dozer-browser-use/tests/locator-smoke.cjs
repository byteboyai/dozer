// Locator error messages must say whether nothing or too much matched. Needs jsdom:
// NODE_PATH=<dir>/node_modules node --test crates/dozer-browser-use/tests/locator-smoke.cjs
const {JSDOM} = require('jsdom');
const {readFileSync} = require('node:fs');
const {join} = require('node:path');
const assert = require('node:assert/strict');
const test = require('node:test');
const source = readFileSync(join(__dirname, '../src/locator_v2.js'), 'utf8');

function locate(locator) {
  const {window} = new JSDOM('<button>Go</button><button>Go</button>', {runScripts: 'outside-only'});
  Object.defineProperty(window.HTMLElement.prototype, 'innerText', {get() { return this.textContent; }});
  try {
    return window.eval(`(${source})`)(locator, '', null);
  } finally { window.close(); }
}

for (const [kind, none, many] of [
  ['css', {kind: 'css', selector: '#absent'}, {kind: 'css', selector: 'button'}],
  ['text', {kind: 'text', text: 'absent'}, {kind: 'text', text: 'Go'}],
]) {
  test(`${kind} locator that matches nothing says so`, () => {
    const result = locate(none);
    assert.equal(result.code, 'not_found');
    assert.match(result.message, /matched no element/);
  });
  test(`${kind} locator that matches several reports the count`, () => {
    const result = locate(many);
    assert.equal(result.code, 'ambiguous_target');
    assert.match(result.message, /matched 2 elements/);
  });
}
