function (action, expiresAt) {
  // Transitional adapter: resolve and validate ONLY. The host performs the
  // actual click/text/scroll through the engine input pipeline (CDP Input),
  // never el.click(), value assignment or synthetic input events.
  var fail = function (code, message) { return {ok: false, code: code, message: message}; };
  try {
    if (Date.now() >= expiresAt) return fail('timeout', 'Command expired before page execution');
    var documentId = String(performance.timeOrigin) + ':' + location.href;
    if (action.document_id !== documentId) {
      return fail('stale_document', 'The page changed; observe this tab again');
    }
    if (action.kind === 'scroll') {
      return {
        ok: true,
        document_id: documentId,
        cx: Math.round(innerWidth / 2),
        cy: Math.round(innerHeight / 2),
      };
    }
    var visible = function (el) {
      var r = el.getBoundingClientRect(), s = getComputedStyle(el);
      return r.width > 0 && r.height > 0 && s.visibility !== 'hidden' && s.display !== 'none';
    };
    var matches = document.querySelectorAll(action.selector);
    if (matches.length !== 1) {
      return fail('ambiguous_target', 'Selector must match exactly one element; observe again');
    }
    var el = matches[0];
    if (!visible(el) || el.disabled || el.closest('[inert]') || el.getAttribute('aria-disabled') === 'true') {
      return fail('not_interactable', 'Element is hidden, inert or disabled');
    }
    if (action.kind === 'fill') {
      var input = el instanceof HTMLInputElement;
      if (!(input || el instanceof HTMLTextAreaElement) || el.readOnly ||
          (input && ['text','search','url','tel','email','password','number'].indexOf(el.type) < 0)) {
        return fail('unsupported_element', 'Fill supports writable text inputs and textareas');
      }
    }
    el.scrollIntoView({block: 'center', inline: 'center'});
    var r = el.getBoundingClientRect();
    var x = Math.round(r.left + r.width / 2);
    var y = Math.round(r.top + r.height / 2);
    if (x < 0 || y < 0 || x >= innerWidth || y >= innerHeight) {
      return fail('not_interactable', 'Element is outside the viewport');
    }
    if (action.kind === 'fill') {
      // Focus and select are not input events; the text itself is inserted by
      // the engine (Input.insertText) and replaces this selection.
      el.focus();
      if (typeof el.select === 'function') el.select();
    }
    return {
      ok: true,
      document_id: documentId,
      x: x,
      y: y,
      tag: el.localName,
      editable: !!(el.isContentEditable || el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement),
    };
  } catch (error) {
    return fail('script_error', String(error && error.message || error).slice(0, 300));
  }
}
