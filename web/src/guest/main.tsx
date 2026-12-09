import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { Guest } from './Guest';
import './guest.css';

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <Guest />
  </StrictMode>,
);
