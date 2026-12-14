import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { App } from './App';
import { SessionProvider } from './api/sessionStore';
import { ThemeProvider } from './components/ThemeContext';
import { bootstrapSessionToken } from './api/client';
import { RingOverlay } from './ring/RingOverlay';
import { NotchWindow } from './ring/NotchWindow';
import './styles/theme.css';
import './styles/layout.css';

if (window.location.hash.startsWith('#/notch')) {
  bootstrapSessionToken();
  createRoot(document.getElementById('root')!).render(
    <StrictMode>
      <ThemeProvider>
        <NotchWindow />
      </ThemeProvider>
    </StrictMode>,
  );
} else if (window.location.hash.startsWith('#/ring-overlay')) {
  bootstrapSessionToken();
  createRoot(document.getElementById('root')!).render(
    <StrictMode>
      <ThemeProvider>
        <RingOverlay />
      </ThemeProvider>
    </StrictMode>,
  );
} else {
  createRoot(document.getElementById('root')!).render(
    <StrictMode>
      <ThemeProvider>
        <SessionProvider>
          <App />
        </SessionProvider>
      </ThemeProvider>
    </StrictMode>,
  );
}
