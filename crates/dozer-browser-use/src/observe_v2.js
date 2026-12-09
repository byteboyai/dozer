function (limits, snapshotId) {
  // v2 observation script: evaluated as `(<function>)(limits)` with
  // `returnByValue: true`. It returns page-controlled data only; target,
  // document and snapshot identity are stamped by the host, never the page.
  var maxChars = Math.max(1, Number(limits && limits.observation_chars) || 1);
  var maxElements = Math.max(1, Number(limits && limits.observation_elements) || 1);

  function isVisible(el) {
    var r = el.getBoundingClientRect();
    var s = getComputedStyle(el);
    return r.width > 0 && r.height > 0 &&
      s.visibility !== 'hidden' && s.display !== 'none' &&
      Number(s.opacity || '1') > 0;
  }

  function roleOf(el) {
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
  }

  // What a field holds is the person's data, never its name; only button inputs
  // are labelled by their value.
  var contentName = function (el) {
    if (el.tagName === 'TEXTAREA') return '';
    if (el.tagName !== 'INPUT') return el.innerText || '';
    return /^(button|submit|reset)$/i.test(el.type) ? el.value : '';
  };
  function nameOf(el) {
    var doc = el.ownerDocument || document;
    var labelledby = el.getAttribute('aria-labelledby');
    if (labelledby) {
      var parts = labelledby.split(/\s+/).map(function (id) {
        var target = doc.getElementById(id);
        return target ? (target.innerText || target.textContent || '') : '';
      });
      var joined = parts.join(' ').trim();
      if (joined) return joined.slice(0, 300);
    }
    var aria = el.getAttribute('aria-label');
    if (aria && aria.trim()) return aria.trim().slice(0, 300);
    var labels = el.labels;
    if (labels && labels.length) {
      var text = Array.prototype.map.call(labels, function (l) {
        return (l.innerText || l.textContent || '');
      }).join(' ').trim();
      if (text) return text.slice(0, 300);
    }
    var fallback = el.getAttribute('placeholder') || el.getAttribute('alt') ||
      el.getAttribute('title') || contentName(el);
    return String(fallback).trim().slice(0, 300);
  }

  function elementInfo(el, nodeId, frameId, frameDocument) {
    var tag = el.tagName.toLowerCase();
    var disabled = !!el.disabled || el.getAttribute('aria-disabled') === 'true';
    var editable = (tag === 'input' && !el.readOnly && !disabled) ||
      (tag === 'textarea' && !el.readOnly && !disabled) ||
      el.getAttribute('contenteditable') === 'true';
    return {
      node_id: nodeId,
      frame_id: frameId,
      frame_document: frameDocument || '',
      role: roleOf(el),
      name: nameOf(el),
      tag: tag,
      visible: isVisible(el),
      enabled: !disabled,
      editable: editable,
    };
  }

  var frames = [{
    frame_id: 'main',
    url: location.href.slice(0, 16384),
    is_main: true,
    cross_origin: false,
    oopif: false,
    status: document.readyState === 'complete' ? 'loaded' : 'loading',
  }];
  var sameOriginFrames = [];
  // Same-origin frames are walked down to MAX_FRAME_DEPTH; a nested frame is
  // named after its parent (`frame-1`, `frame-1-1`, ...). The ids are this
  // observation's own: they identify where a ref's element lives, and the page
  // re-checks the element's document token before any action.
  var MAX_FRAME_DEPTH = 4;
  function scanFrames(rootDocument, prefix, depth) {
    var iframes = rootDocument.querySelectorAll('iframe,frame');
    for (var i = 0; i < iframes.length; i++) {
      var frame = iframes[i];
      var src = String(frame.getAttribute('src') || '').slice(0, 16384);
      var info = {
        frame_id: (prefix || 'frame') + '-' + (i + 1),
        url: src,
        is_main: false,
        cross_origin: false,
        oopif: false,
        status: 'unavailable:not_loaded',
      };
      var childDocument = null;
      try {
        var doc = frame.contentDocument;
        if (doc) {
          childDocument = doc;
          info.url = String(doc.location.href || src).slice(0, 16384);
          info.status = doc.readyState === 'complete' ? 'loaded' : 'loading';
          sameOriginFrames.push({
            frame_id: info.frame_id,
            document: doc,
            token: String((doc.defaultView && doc.defaultView.performance.timeOrigin) || '') + ':' + info.url,
          });
        } else {
          info.cross_origin = true;
          info.status = 'unavailable:cross_origin';
        }
      } catch (error) {
        info.cross_origin = true;
        info.status = 'unavailable:cross_origin';
      }
      frames.push(info);
      if (childDocument && depth < MAX_FRAME_DEPTH) {
        scanFrames(childDocument, info.frame_id, depth + 1);
      }
    }
  }
  scanFrames(document, '', 1);

  var selector = 'a[href],button,input,textarea,select,[role="button"],[role="link"],' +
    '[role="textbox"],[role="checkbox"],[role="combobox"],[contenteditable="true"]';
  var elements = [];
  var refs = {};
  var total = 0;
  function collect(root, frameId, frameDocument) {
    var matches = root.querySelectorAll(selector);
    for (var j = 0; j < matches.length; j++) {
      total += 1;
      if (elements.length < maxElements) {
        var nodeId = 'n' + (elements.length + 1);
        elements.push(elementInfo(matches[j], nodeId, frameId, frameDocument));
        refs[nodeId] = matches[j];
      }
    }
    var all = root.querySelectorAll('*');
    for (var k = 0; k < all.length; k++) {
      if (all[k].shadowRoot) collect(all[k].shadowRoot, frameId, frameDocument);
    }
  }
  collect(document, 'main', '');
  for (var f = 0; f < sameOriginFrames.length; f++) {
    collect(sameOriginFrames[f].document, sameOriginFrames[f].frame_id, sameOriginFrames[f].token);
  }

  // Snapshot-scoped refs live in the page realm; the host stamps target,
  // document and snapshot identity and checks them again before any action.
  globalThis.__dozerRefs = { snapshot_id: String(snapshotId || ''), nodes: refs };

  var fullText = document.body ? (document.body.innerText || '') : '';
  return {
    url: location.href.slice(0, 16384),
    title: String(document.title || '').slice(0, 1000),
    ready_state: document.readyState,
    viewport: {
      width: innerWidth,
      height: innerHeight,
      scroll_x: scrollX,
      scroll_y: scrollY,
    },
    frames: frames,
    text: fullText.slice(0, maxChars),
    text_total: fullText.length,
    elements: elements,
    elements_total: total,
  };
}
