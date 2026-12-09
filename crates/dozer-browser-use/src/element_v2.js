// Element taxonomy shared by the v2 locator and the v2 observation. Both
// scripts are injected as `(function () { <this file>; return (<entry>)(...); })()`
// so an observation cannot call an element a `link` that a locator will not
// click, and both agree on what a name is.
//
// Names are compared after trimming and folding every run of whitespace (ASCII
// or full-width U+3000) into one space: menu and tab labels are usually written
// as `<a> 模型指标</a>` and the leading space is not part of the name a person
// reads.
function normalizeName(value) {
  return String(value == null ? '' : value).replace(/[\s\u3000]+/g, ' ').trim();
}

// What a field holds is the person's data, never its name; only button inputs
// are labelled by their value.
function contentName(el) {
  if (el.tagName === 'TEXTAREA') return '';
  if (el.tagName !== 'INPUT') return el.innerText || '';
  return /^(button|submit|reset)$/i.test(el.type) ? el.value : '';
}

function nameOf(el) {
  var doc = el.ownerDocument || document;
  var labelledby = el.getAttribute('aria-labelledby');
  if (labelledby) {
    var joined = labelledby.split(/\s+/).map(function (id) {
      var target = doc.getElementById(id);
      return target ? (target.innerText || target.textContent || '') : '';
    }).join(' ');
    var referenced = normalizeName(joined);
    if (referenced) return referenced.slice(0, 300);
  }
  var aria = normalizeName(el.getAttribute('aria-label'));
  if (aria) return aria.slice(0, 300);
  if (el.labels && el.labels.length) {
    var labelText = normalizeName(Array.prototype.map.call(el.labels, function (label) {
      return (label.innerText || label.textContent || '');
    }).join(' '));
    if (labelText) return labelText.slice(0, 300);
  }
  return normalizeName(el.getAttribute('placeholder') || el.getAttribute('alt') ||
    el.getAttribute('title') || contentName(el)).slice(0, 300);
}

function roleOf(el) {
  var explicit = el.getAttribute('role');
  if (explicit) return explicit;
  var tag = el.tagName;
  // An anchor without href is not navigable but is still a link to a person:
  // menus and tabs are commonly `<a>` with a click handler.
  if (tag === 'A') return 'link';
  if (tag === 'BUTTON') return 'button';
  if (tag === 'SELECT') return 'combobox';
  if (tag === 'TEXTAREA') return 'textbox';
  if (tag === 'INPUT') {
    var type = (el.getAttribute('type') || 'text').toLowerCase();
    if (type === 'checkbox') return 'checkbox';
    if (type === 'radio') return 'radio';
    if (type === 'submit' || type === 'button' || type === 'reset') return 'button';
    return 'textbox';
  }
  return '';
}
