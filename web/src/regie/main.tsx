// Strata Call, la régie : les canaux, l'Off et les invitations, derrière le Core.
import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import '@strata/ui/styles.css';
import './call.css';
import { ContextMenuHost, DialogHost, Toasts, installEscape, installTooltips } from '@strata/ui';
import { App } from './App';

installTooltips();
installEscape();

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <App />
    <Toasts />
    <DialogHost />
    <ContextMenuHost />
  </StrictMode>,
);
