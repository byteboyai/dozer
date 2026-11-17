(async () => {
  const deadline = Date.now() + 2000;
  while (Date.now() < deadline) {
    const state = window.__probeState;
    if (state && !state.pending) return JSON.stringify(state);
    await new Promise(r => setTimeout(r, 25));
  }
  return JSON.stringify({ error: 'probe state timeout', href: location.href });
})()
