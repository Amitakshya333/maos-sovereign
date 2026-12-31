import { StrictMode, useEffect, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { App } from './App';
import { SessionProvider } from './api/sessionStore';
import { ThemeProvider } from './components/ThemeContext';
import { bootstrapSessionToken } from './api/client';
import { RingOverlay } from './ring/RingOverlay';
import { NotchWindow } from './ring/NotchWindow';
import './styles/theme.css';
import './styles/layout.css';

type RouteMode = 'app' | 'notch' | 'ring-overlay';

function readRouteMode(hash: string): RouteMode {
  if (hash.startsWith('#/notch')) return 'notch';
  if (hash.startsWith('#/ring-overlay')) return 'ring-overlay';
  return 'app';
}

function RootRouter() {
  const [route, setRoute] = useState<RouteMode>(() => readRouteMode(window.location.hash));

  useEffect(() => {
    const onHash = () => {
      const next = readRouteMode(window.location.hash);
      if (next !== 'app') bootstrapSessionToken();
      setRoute(next);
    };
    window.addEventListener('hashchange', onHash);
    return () => window.removeEventListener('hashchange', onHash);
  }, []);

  if (route === 'notch') {
    bootstrapSessionToken();
    return (
      <ThemeProvider>
        <NotchWindow />
      </ThemeProvider>
    );
  }
  if (route === 'ring-overlay') {
    bootstrapSessionToken();
    return (
      <ThemeProvider>
        <RingOverlay />
      </ThemeProvider>
    );
  }
  return (
    <ThemeProvider>
      <SessionProvider>
        <App />
      </SessionProvider>
    </ThemeProvider>
  );
}

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <RootRouter />
  </StrictMode>,
);
