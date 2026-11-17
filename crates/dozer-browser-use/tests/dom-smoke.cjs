// Fast DOM contract smoke test. Requires jsdom (not a production dependency).
// npm install --prefix /tmp/dozer-dom jsdom
// NODE_PATH=/tmp/dozer-dom/node_modules node --test crates/dozer-browser-use/tests/dom-smoke.cjs
const {JSDOM} = require('jsdom');
const {readFileSync} = require('node:fs');
const {join} = require('node:path');
const assert = require('node:assert/strict');
const test = require('node:test');
const source = readFileSync(join(__dirname, '../src/dom.js'), 'utf8');

function fixture() {
  const dom = new JSDOM(`<title>Fixture</title><body>
    <input id="name"><input id="password" type="password" value="private-value">
    <input id="upload" type="file"><textarea id="readonly" readonly></textarea>
    <button id="submit">Submit</button><button disabled id="disabled">Disabled</button>
    <button style="display:none" id="hidden">Hidden</button><div id="result"></div>`,
    {url: 'https://example.com/', runScripts: 'outside-only'});
  const {window} = dom;
  // jsdom has no layout/innerText implementation. DOM selectors, prototypes and events are real.
  window.HTMLElement.prototype.getBoundingClientRect = () => ({width: 100, height: 20});
  window.HTMLElement.prototype.scrollIntoView = () => {};
  Object.defineProperty(window.HTMLElement.prototype, 'innerText', {get() { return this.textContent; }});
  window.scrollBy = ({left, top}) => { window.scrollX += left; window.scrollY += top; };
  const operation = window.eval(`(${source})`);
  const call = (action, deadline = Date.now() + 10000) => operation(action, deadline);
  const documentId = call({kind: 'observe'}).data.document_id;
  return {window, call, documentId, close: () => window.close()};
}

test('observe returns unique selectors and bounded text without input values', () => {
  const f = fixture();
  try {
    const result = f.call({kind: 'observe'});
    assert.equal(result.ok, true);
    assert.equal(result.data.title, 'Fixture');
    assert.equal(JSON.stringify(result).includes('private-value'), false);
    for (const element of result.data.elements)
      assert.equal(f.window.document.querySelectorAll(element.selector).length, 1);
    f.window.document.body.append('x'.repeat(20000));
    const large = f.call({kind: 'observe'}).data;
    assert.equal(large.text.length, 16000);
    assert.equal(large.truncated, true);
  } finally { f.close(); }
});

test('fill uses the native value setter and events; click updates the page', () => {
  const f = fixture();
  try {
    const input = f.window.document.querySelector('#name');
    const events = [];
    input.addEventListener('input', () => events.push('input'));
    input.addEventListener('change', () => events.push('change'));
    const text = `中文 "; alert('injection');`;
    assert.equal(f.call({kind: 'fill', document_id: f.documentId, selector: '#name', text}).ok, true);
    assert.equal(input.value, text);
    assert.deepEqual(events, ['input', 'change']);
    f.window.document.querySelector('#submit').onclick = () => {
      f.window.document.querySelector('#result').textContent = input.value;
    };
    assert.equal(f.call({kind: 'click', document_id: f.documentId, selector: '#submit'}).ok, true);
    assert.equal(f.window.document.querySelector('#result').textContent, text);
    assert.equal(f.call({kind: 'scroll', document_id: f.documentId, x: 0, y: 100}).data.scroll_y, 100);
  } finally { f.close(); }
});

test('stale documents, expired commands and invalid targets do not mutate the page', () => {
  const f = fixture();
  try {
    const click = selector => ({kind: 'click', document_id: f.documentId, selector});
    assert.equal(f.call(click('button')).code, 'ambiguous_target');
    assert.equal(f.call(click('#disabled')).code, 'not_interactable');
    assert.equal(f.call(click('#hidden')).code, 'not_interactable');
    assert.equal(f.call(click('#submit'), 0).code, 'timeout');
    for (const selector of ['#upload', '#readonly'])
      assert.equal(f.call({kind: 'fill', document_id: f.documentId, selector, text: 'x'}).code, 'unsupported_element');
    f.window.history.replaceState({}, '', '/next');
    assert.equal(f.call(click('#submit')).code, 'stale_document');
    assert.notEqual(f.call({kind: 'observe'}).data.document_id, f.documentId);
  } finally { f.close(); }
});
