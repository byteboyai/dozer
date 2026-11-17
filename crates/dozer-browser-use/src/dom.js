function (action, expiresAt) {
  const fail = (code, message) => ({ok: false, code, message});
  try {
    if (Date.now() >= expiresAt) return fail('timeout', 'Command expired before page execution');
    const documentId = String(performance.timeOrigin) + ':' + location.href;
    if (action.kind !== 'observe' && action.document_id !== documentId)
      return fail('stale_document', 'The page changed; observe this tab again');
    const visible = el => {
      const r = el.getBoundingClientRect(), s = getComputedStyle(el);
      return r.width > 0 && r.height > 0 && s.visibility !== 'hidden' && s.display !== 'none';
    };
    const selector = el => {
      const path = [];
      while (el && el.nodeType === 1) {
        const tag = el.localName;
        const peers = el.parentElement ? Array.from(el.parentElement.children).filter(e => e.localName === tag) : [el];
        path.unshift(tag + ':nth-of-type(' + (peers.indexOf(el) + 1) + ')');
        el = el.parentElement;
      }
      return path.join(' > ');
    };
    let data;
    if (action.kind === 'observe') {
      const all = Array.from(document.querySelectorAll('a,button,input,textarea,select,[role="button"],[contenteditable="true"]')).filter(visible);
      data = {
        document_id: documentId, url: location.href.slice(0, 16384), title: document.title.slice(0, 1000),
        ready_state: document.readyState,
        text: (document.body ? document.body.innerText : '').slice(0, 16000),
        elements: all.slice(0, 100).map(el => ({
          selector: selector(el).slice(0, 4096), tag: el.localName,
          role: el.getAttribute('role'), type: el.getAttribute('type'),
          name: (el.getAttribute('aria-label') || el.getAttribute('placeholder') || el.innerText || '').slice(0, 300),
          disabled: !!el.disabled,
        })),
        truncated: all.length > 100 || (document.body && document.body.innerText.length > 16000),
        viewport: {width: innerWidth, height: innerHeight, scroll_x: scrollX, scroll_y: scrollY},
        frames: document.querySelectorAll('iframe,frame').length,
      };
    } else if (action.kind === 'scroll') {
      window.scrollBy({left: action.x, top: action.y, behavior: 'instant'});
      data = {status: 'dispatched', document_id: documentId, scroll_x: scrollX, scroll_y: scrollY};
    } else {
      const matches = document.querySelectorAll(action.selector);
      if (matches.length !== 1) return fail('ambiguous_target', 'Selector must match exactly one element; observe again');
      const el = matches[0];
      if (!visible(el) || el.disabled || el.closest('[inert]') || el.getAttribute('aria-disabled') === 'true')
        return fail('not_interactable', 'Element is hidden, inert or disabled');
      if (action.kind === 'click') {
        if (typeof el.click !== 'function') return fail('unsupported_element', 'Element has no DOM click operation');
        el.scrollIntoView({block: 'center'});
        el.click();
      } else if (action.kind === 'fill') {
        const input = el instanceof HTMLInputElement;
        if (!(input || el instanceof HTMLTextAreaElement) || el.readOnly ||
            (input && !['text','search','url','tel','email','password','number'].includes(el.type)))
          return fail('unsupported_element', 'Fill supports writable text inputs and textareas');
        const proto = input ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype;
        const setter = Object.getOwnPropertyDescriptor(proto, 'value').set;
        el.focus(); setter.call(el, action.text);
        el.dispatchEvent(new Event('input', {bubbles: true}));
        el.dispatchEvent(new Event('change', {bubbles: true}));
      } else return fail('unsupported_action', 'Unknown DOM operation');
      data = {status: 'dispatched', document_id: documentId};
    }
    return {ok: true, data};
  } catch (error) {
    return fail('script_error', String(error.message || error).slice(0, 1000));
  }
}
