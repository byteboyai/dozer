// A field's content is never its name: what the person typed must not reach the agent
// through an element listing. Needs jsdom, see locator-smoke.cjs.
const {JSDOM} = require('jsdom');
const {readFileSync} = require('node:fs');
const {join} = require('node:path');
const assert = require('node:assert/strict');
const test = require('node:test');
const script = (name) => readFileSync(join(__dirname, '../src', name), 'utf8');
// Both page scripts are injected with the shared element taxonomy in scope.
const wrapped = (name) =>
  `(function () {\n${script('element_v2.js')}\nreturn (${script(name)})(arguments[0], arguments[1], arguments[2]);\n})`;

function page() {
  const {window} = new JSDOM(`<input type="password" value="s3cret"><input value="typed-text">
    <input type="hidden" value="csrf-token"><textarea>draft-note</textarea>
    <input type="submit" value="Send it">`, {runScripts: 'outside-only'});
  window.HTMLElement.prototype.getBoundingClientRect = () => ({width: 100, height: 20});
  Object.defineProperty(window.HTMLElement.prototype, 'innerText', {get() { return this.textContent; }});
  return window;
}
const PRIVATE = ['s3cret', 'typed-text', 'csrf-token', 'draft-note'];

test('observe names buttons by value and never other fields', () => {
  const window = page();
  try {
    const result = window.eval(wrapped('observe_v2.js'))(
      {observation_chars: 1000, observation_elements: 50}, 's1');
    const names = Array.from(result.elements, (e) => e.name);
    assert.equal(names.length, 5);
    for (const value of PRIVATE) assert.equal(names.includes(value), false, value);
    assert.equal(names.includes('Send it'), true);
  } finally { window.close(); }
});

test('locators cannot find a field by what it contains', () => {
  const window = page();
  try {
    const locate = (locator, snapshot, intent) =>
      window.eval(wrapped('locator_v2.js'))(locator, snapshot, intent);
    for (const value of PRIVATE) {
      const result = locate({kind: 'role_name', role: 'textbox', name: value, exact: true}, '', 'probe');
      assert.equal(result.code, 'not_found', value);
    }
    assert.equal(locate({kind: 'role_name', role: 'button', name: 'Send it', exact: true}, '', 'probe').ok, true);
  } finally { window.close(); }
});
