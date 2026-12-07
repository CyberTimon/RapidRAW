import React from 'react';
import { createRoot } from 'react-dom/client';
import { getCurrentWindow } from '@tauri-apps/api/window';
import App from './App';
import AppErrorBoundary from './components/ui/AppErrorBoundary';
import ViewerWindow from './window/ViewerWindow';
import { installFrontendLogBridge } from './utils/frontendLogBridge';
import { initDisplayScale } from './utils/displayScale';
import './styles.css';

installFrontendLogBridge();
initDisplayScale();

const isViewerWindow = getCurrentWindow().label === 'viewer';

const root = createRoot(document.getElementById('root')!);
root.render(
  <React.StrictMode>
    <AppErrorBoundary scope="app">{isViewerWindow ? <ViewerWindow /> : <App />}</AppErrorBoundary>
  </React.StrictMode>,
);
