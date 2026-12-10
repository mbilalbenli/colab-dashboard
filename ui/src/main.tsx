import React from 'react';
import ReactDOM from 'react-dom/client';
import { App } from './App';
import { TrayDetailView } from './components/TrayDetailView';
// Bundled (offline) typefaces: the desktop webview must not depend on system fonts or a CDN.
import '@fontsource-variable/ibm-plex-sans/wght.css';
import '@fontsource-variable/jetbrains-mono/wght.css';
import './styles/theme.css';

const isTrayDetail =
  typeof window !== 'undefined' && window.location.hash.startsWith('#/tray-detail');

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    {isTrayDetail ? <TrayDetailView /> : <App />}
  </React.StrictMode>
);
