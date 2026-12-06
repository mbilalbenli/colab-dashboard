import React from 'react';
import ReactDOM from 'react-dom/client';
import { App } from './App';
import { TrayDetailView } from './components/TrayDetailView';
import './styles/theme.css';

const isTrayDetail =
  typeof window !== 'undefined' && window.location.hash.startsWith('#/tray-detail');

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    {isTrayDetail ? <TrayDetailView /> : <App />}
  </React.StrictMode>
);
