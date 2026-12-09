function (locator, snapshotId, intent) {
  // v2 locator resolution: resolve to exactly one visible, interactable element
  // and return its viewport center. Ref locators are bound to the snapshot that
  // produced them; no input is synthesized here.
  var fail = function (code, message) { return {ok: false, code: code, message: message}; };
  var text = function (value) { return String(value == null ? '' : value); };
  var quoted = function (value) {
    return '"' + text(value).slice(0, 60) + '"';
  };
  // A miss has to say which locator missed and what the page does have: an
  // agent that only hears "not found" retries the same guess.
  var describe = function (locator) {
    if (locator.kind === 'role_name') {
      return 'role=' + locator.role + (locator.name ? ' name=' + quoted(locator.name) : '');
    }
    if (locator.kind === 'text') return 'text ' + quoted(locator.text);
    if (locator.kind === 'label') return 'label ' + quoted(locator.text);
    if (locator.kind === 'css') return 'CSS selector ' + quoted(locator.selector);
    return text(locator.kind);
  };
  var wantedName = function (locator) {
    return text(locator.name || locator.text || locator.selector || '');
  };
  var bigrams = function (value) {
    var set = {}, source = text(value).toLowerCase();
    for (var i = 0; i + 1 < source.length; i++) set[source.slice(i, i + 2)] = true;
    return set;
  };
  var similarity = function (wanted, name) {
    var want = text(wanted).toLowerCase(), have = text(name).toLowerCase();
    if (!want || !have) return 0;
    if (have.indexOf(want) >= 0 || want.indexOf(have) >= 0) return 2;
    var left = bigrams(want), right = bigrams(have), shared = 0, total = 0;
    for (var key in left) { total += 1; if (right[key]) shared += 1; }
    for (var other in right) { if (!left[other]) total += 1; }
    return total ? shared / total : 0;
  };
  // What a field holds is the person's data, never its name; only button inputs
  // are labelled by their value.
  var contentName = function (el) {
    if (el.tagName === 'TEXTAREA') return '';
    if (el.tagName !== 'INPUT') return el.innerText || '';
    return /^(button|submit|reset)$/i.test(el.type) ? el.value : '';
  };
  var nameOf = function (el) {
    var labelledby = el.getAttribute('aria-labelledby');
    if (labelledby) {
      var joined = labelledby.split(/\s+/).map(function (id) {
        var target = document.getElementById(id);
        return target ? (target.innerText || target.textContent || '') : '';
      }).join(' ').trim();
      if (joined) return joined;
    }
    var aria = el.getAttribute('aria-label');
    if (aria && aria.trim()) return aria.trim();
    if (el.labels && el.labels.length) {
      var text = Array.prototype.map.call(el.labels, function (l) {
        return (l.innerText || l.textContent || '');
      }).join(' ').trim();
      if (text) return text;
    }
    return String(el.getAttribute('placeholder') || el.getAttribute('alt') ||
      el.getAttribute('title') || contentName(el)).trim();
  };
  var roleOf = function (el) {
    var explicit = el.getAttribute('role');
    if (explicit) return explicit;
    var tag = el.tagName;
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
  };
  var visible = function (el) {
    var r = el.getBoundingClientRect(), s = getComputedStyle(el);
    return r.width > 0 && r.height > 0 && s.visibility !== 'hidden' && s.display !== 'none';
  };
  var candidates = function () {
    var selector = 'a[href],button,input,textarea,select,[role],[contenteditable="true"]';
    var out = [];
    var walk = function (root) {
      var found = root.querySelectorAll(selector);
      for (var i = 0; i < found.length; i++) {
        if (out.indexOf(found[i]) < 0) out.push(found[i]);
      }
      var frames = root.querySelectorAll('iframe,frame');
      for (var f = 0; f < frames.length; f++) {
        try {
          var child = frames[f].contentDocument;
          if (child) walk(child);
        } catch (error) { /* cross-origin frame: list it, do not guess content */ }
      }
      var all = root.querySelectorAll('*');
      for (var j = 0; j < all.length; j++) {
        if (all[j].shadowRoot) walk(all[j].shadowRoot);
      }
    };
    walk(document);
    return out;
  };
  // At most five visible, named interactive elements, ranked by how close their
  // name is to what was asked for; ties break on the name so a rerun of the
  // same miss is deterministic.
  var nearest = function (wanted, limit) {
    var listed = candidates();
    var seen = {};
    var ranked = [];
    for (var i = 0; i < listed.length; i++) {
      if (!visible(listed[i])) continue;
      var name = nameOf(listed[i]);
      if (!name) continue;
      var role = roleOf(listed[i]);
      var label = (role ? role + ' ' : '') + quoted(name);
      if (seen[label]) continue;
      seen[label] = true;
      ranked.push({label: label, score: similarity(wanted, name), name: name});
    }
    ranked.sort(function (left, right) {
      if (right.score !== left.score) return right.score - left.score;
      return left.name < right.name ? -1 : left.name > right.name ? 1 : 0;
    });
    return ranked.slice(0, limit).map(function (item) { return item.label; });
  };
  var unresolved = function (locator, count) {
    var what = describe(locator);
    if (count > 0) {
      return fail('ambiguous_target', what + ' matched ' + count +
        ' elements; it must match exactly one');
    }
    var closest = locator.kind === 'css' ? [] : nearest(wantedName(locator), 5);
    return fail('not_found', 'No element matched ' + what +
      (closest.length
        ? '; closest: ' + closest.join(', ')
        : '; nothing interactable matched; observe again'));
  };
  var bringIntoView = function (el) {
    el.scrollIntoView({block: 'center', inline: 'center'});
    var win = el.ownerDocument && el.ownerDocument.defaultView;
    var frame = win && win.frameElement;
    var guard = 0;
    while (frame && guard++ < 16) {
      frame.scrollIntoView({block: 'center', inline: 'center'});
      var parentWin = frame.ownerDocument && frame.ownerDocument.defaultView;
      frame = parentWin && parentWin.frameElement;
    }
  };
  var absolutePoint = function (el) {
    var rect = el.getBoundingClientRect();
    var x = rect.left + rect.width / 2;
    var y = rect.top + rect.height / 2;
    var win = el.ownerDocument && el.ownerDocument.defaultView;
    var frame = win && win.frameElement;
    var guard = 0;
    while (frame && guard++ < 16) {
      var frameRect = frame.getBoundingClientRect();
      x += frameRect.left + frame.clientLeft;
      y += frameRect.top + frame.clientTop;
      var parentWin = frame.ownerDocument && frame.ownerDocument.defaultView;
      frame = parentWin && parentWin.frameElement;
    }
    return {x: Math.round(x), y: Math.round(y)};
  };
  var matchesText = function (actual, wanted, exact) {
    return exact ? actual === wanted : actual.indexOf(wanted) >= 0;
  };

  try {
    var el = null;
    var nodeId = null;
    if (locator.kind === 'element_ref') {
      var store = globalThis.__dozerRefs;
      if (!store || store.snapshot_id !== String(snapshotId || '')) {
        return fail('stale_snapshot', 'Refs belong to an older snapshot; observe again');
      }
      nodeId = locator.element && locator.element.node_id;
      el = nodeId ? store.nodes[nodeId] : null;
      if (!el || !el.isConnected) {
        return fail('stale_element', 'Element is no longer attached; observe again');
      }
      // A ref into a child frame is only as good as that frame's document: after
      // the frame navigates or reloads, the old document is no longer the frame's
      // active one and its nodes must not be acted on (a new page at the same
      // position would otherwise be hit). The observation stamped the frame's
      // document token (`<timeOrigin>:<url>`) as the tail of the ref's document id.
      var ownerDoc = el.ownerDocument;
      if (ownerDoc && ownerDoc !== document) {
        var ownerWin = ownerDoc.defaultView;
        var token = ownerWin
          ? String(ownerWin.performance.timeOrigin) + ':' + String(ownerDoc.location.href).slice(0, 16384)
          : '';
        var expected = String((locator.element && locator.element.document_id) || '');
        var tail = ':' + token;
        if (!ownerWin || !ownerWin.frameElement || !token ||
            expected.length < tail.length ||
            expected.slice(expected.length - tail.length) !== tail) {
          return fail('stale_element', 'The frame changed since the observation; observe again');
        }
      }
    } else if (locator.kind === 'css') {
      var found = document.querySelectorAll(locator.selector);
      if (found.length !== 1) {
        return unresolved(locator, found.length);
      }
      el = found[0];
    } else {
      var all = candidates();
      var matched = [];
      for (var i = 0; i < all.length; i++) {
        var candidate = all[i];
        var ok = false;
        if (locator.kind === 'role_name') {
          ok = roleOf(candidate) === locator.role &&
            (!locator.name || matchesText(nameOf(candidate), locator.name, locator.exact));
        } else if (locator.kind === 'label') {
          ok = !!(candidate.labels && candidate.labels.length) &&
            Array.prototype.some.call(candidate.labels, function (label) {
              return matchesText((label.innerText || label.textContent || '').trim(), locator.text, locator.exact);
            });
        } else if (locator.kind === 'text') {
          ok = matchesText((candidate.innerText || candidate.textContent || '').trim(), locator.text, locator.exact);
        }
        if (ok) matched.push(candidate);
      }
      if (matched.length !== 1) {
        return unresolved(locator, matched.length);
      }
      el = matched[0];
    }
    if (intent === 'probe') {
      // Read-only wait polling: report presence, visibility and text without
      // scrolling, focusing or failing on a hidden element.
      return {
        ok: true,
        node_id: nodeId,
        visible: visible(el),
        text: String(el.innerText || el.textContent || '').trim().slice(0, 4000),
      };
    }
    if (!visible(el) || el.disabled || el.closest('[inert]') ||
        el.getAttribute('aria-disabled') === 'true') {
      return fail('not_interactable', 'Element is hidden, inert or disabled');
    }
    var tag = el.localName;
    var editable = !!(el.isContentEditable ||
      ((tag === 'input' || tag === 'textarea') && !el.readOnly));
    if (intent === 'fill') {
      if (!editable) {
        return fail('unsupported_element', 'Fill supports writable text inputs and textareas');
      }
      // Focus and selection are not input events; the host inserts the text
      // through the engine (Input.insertText) replacing this selection.
      el.focus();
      if (typeof el.select === 'function') el.select();
    }
    if (intent === 'type' || intent === 'focus') {
      if (!editable && intent === 'type') {
        return fail('unsupported_element', 'Type supports writable text inputs and textareas');
      }
      if (typeof el.focus === 'function') el.focus();
    }
    if (intent === 'check') {
      var inputType = el.localName === 'input'
        ? (el.getAttribute('type') || '').toLowerCase() : '';
      if (inputType !== 'checkbox' && inputType !== 'radio') {
        return fail('unsupported_element', 'Check supports checkbox and radio inputs');
      }
    }
    if (intent === 'select') {
      var root = el.getRootNode ? el.getRootNode() : null;
      if (el.localName !== 'select' || root !== document) {
        return fail('unsupported_element',
          'Select supports <select> elements in the main document');
      }
    }
    // `no_scroll` resolves a drag destination without moving the page, so the
    // source point resolved first stays valid; an off-screen end fails below.
    if (intent !== 'no_scroll') bringIntoView(el);
    var box = el.getBoundingClientRect();
    var point = absolutePoint(el);
    var x = point.x;
    var y = point.y;
    if (x < 0 || y < 0 || x >= innerWidth || y >= innerHeight) {
      return fail('not_interactable', 'Element is outside the viewport');
    }
    var extra = {};
    if (intent === 'check') {
      extra.checked = !!el.checked;
    }
    if (intent === 'select') {
      extra.options = Array.prototype.map.call(el.options, function (option) {
        return String(option.value);
      });
      extra.values = Array.prototype.filter.call(el.options, function (option) {
        return option.selected;
      }).map(function (option) { return String(option.value); });
      extra.multiple = !!el.multiple;
      // A path is enough to re-find this exact element for the value change;
      // it is only produced for a select in the main document.
      var parts = [];
      var node = el;
      var guard = 0;
      while (node && node.nodeType === 1 && node !== document.body && guard++ < 16) {
        var part = node.localName;
        var parent = node.parentElement;
        if (parent) {
          var index = 1;
          for (var sibling = node.previousElementSibling; sibling;
               sibling = sibling.previousElementSibling) {
            if (sibling.localName === node.localName) index++;
          }
          part += ':nth-of-type(' + index + ')';
        }
        parts.unshift(part);
        node = parent;
      }
      if (node === document.body) parts.unshift('body');
      extra.selector = parts.join(' > ');
    }
    var result = {
      ok: true,
      node_id: nodeId,
      role: roleOf(el),
      name: nameOf(el).slice(0, 300),
      tag: tag,
      x: x,
      y: y,
      width: box.width,
      height: box.height,
      editable: editable,
    };
    for (var key in extra) result[key] = extra[key];
    return result;
  } catch (error) {
    return fail('script_error', String(error && error.message || error).slice(0, 300));
  }
}
