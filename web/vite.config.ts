// L'interface de Strata Call : la régie (index.html, derrière le Core) et la page des invités
// (guest.html, servie sous /j/ par l'écouteur public). `base: './'` : les fichiers de l'invité se
// trouvent sous /j/assets/. `npm run dev` : avec strata-call lancé à côté (CALL, sinon
// http://127.0.0.1:8107 ; la page invité, elle, s'ouvre sur l'écouteur public en HTTPS).
import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import { resolve } from 'node:path';

const call = process.env.CALL ?? 'http://127.0.0.1:8107';

export default defineConfig({
  base: './',
  plugins: [react()],
  resolve: { dedupe: ['react', 'react-dom', 'zustand', 'lucide-react'] },
  build: {
    assetsDir: 'assets',
    modulePreload: { polyfill: false },
    rollupOptions: { input: { index: resolve(__dirname, 'index.html'), guest: resolve(__dirname, 'guest.html') } },
  },
  server: { proxy: { '/api': { target: call, ws: true } } },
});
