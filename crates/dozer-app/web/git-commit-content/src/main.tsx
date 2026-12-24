import { render } from 'preact';
import { useState, useEffect } from 'preact/hooks';
import './styles.css';
import { App } from './components/App.tsx';
import { applyEnvelope, DEFAULT_LOCALE, type PushState } from './protocol.ts';
import { setLocale } from './i18n.ts';
import { send } from './ipc.ts';

function applyThemeFromUrl() {
  const theme = new URLSearchParams(location.search).get('theme');
  document.documentElement.dataset.theme = theme === 'light' ? 'light' : 'dark';
}

function Root() {
  const [state, setState] = useState<PushState>({
    revision: 0,
    payload: null,
    locale: DEFAULT_LOCALE,
    localeRevision: 0,
  });

  useEffect(() => {
    window.__dozer = {
      dispatch(json: string) {
        setState((prev) => {
          const next = applyEnvelope(prev, json);
          setLocale(next.locale);
          return next;
        });
      },
    };
    send({ kind: 'ready' });
    return () => {
      delete window.__dozer;
    };
  }, []);

  if (!state.payload) return null;
  return <App payload={state.payload} revision={state.revision} />;
}

applyThemeFromUrl();
render(<Root />, document.getElementById('root')!);
