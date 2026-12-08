function (selector, values) {
  // Select-control value change. `<select>` has no engine input event that
  // picks an option, so the host re-finds the already-validated element and
  // applies the same DOM state a user selection would: `option.selected`
  // followed by the standard `input`/`change` events.
  var fail = function (code, message) { return {ok: false, code: code, message: message}; };
  try {
    var el = selector ? document.querySelector(selector) : null;
    if (!el || el.localName !== 'select' || !el.isConnected) {
      return fail('stale_element', 'The select element changed; observe again');
    }
    var wanted = values || [];
    if (!el.multiple && wanted.length !== 1) {
      return fail('invalid_params', 'A single-select needs exactly one value');
    }
    var found = {};
    for (var i = 0; i < el.options.length; i++) {
      var option = el.options[i];
      var value = String(option.value);
      var selected = wanted.indexOf(value) >= 0;
      option.selected = selected;
      if (selected) found[value] = true;
    }
    var missing = wanted.filter(function (value) { return !found[value]; });
    if (missing.length) {
      return fail('not_found', 'No option has the requested value');
    }
    el.dispatchEvent(new Event('input', {bubbles: true}));
    el.dispatchEvent(new Event('change', {bubbles: true}));
    var selectedValues = [];
    for (var j = 0; j < el.options.length; j++) {
      if (el.options[j].selected) selectedValues.push(String(el.options[j].value));
    }
    return {ok: true, values: selectedValues};
  } catch (error) {
    return fail('script_error', String(error && error.message || error).slice(0, 300));
  }
}
