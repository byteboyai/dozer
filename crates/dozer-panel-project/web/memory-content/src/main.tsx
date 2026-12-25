import { render } from 'preact';
import { useEffect, useState } from 'preact/hooks';
import './styles.css';
import { App } from './App.tsx';
import { send } from './ipc.ts';
import { applyEnvelope } from './protocol.ts';
import type { Envelope } from './types.ts';

// 主题由 URL `?theme=light|dark` 注入,缺省回落 dark。
const theme = new URLSearchParams(location.search).get('theme');
document.documentElement.dataset.theme = theme === 'light' ? 'light' : 'dark';

function Root() {
  const [state, setState] = useState<Envelope | null>(null);
  useEffect(() => {
    window.__dozer = {
      dispatch(json: string) {
        setState((prev) => applyEnvelope(prev, json));
      },
    };
    const onError = (e: ErrorEvent) => send({ kind: 'failed', reason: String(e.message) });
    window.addEventListener('error', onError);
    send({ kind: 'ready' });
    return () => {
      window.removeEventListener('error', onError);
      delete window.__dozer;
    };
  }, []);
  return state ? <App payload={state.payload} /> : null;
}

render(<Root />, document.getElementById('root')!);
