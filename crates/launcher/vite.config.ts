import { defineConfig } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import tailwindcss from '@tailwindcss/vite';

const host = process.env['TAURI_DEV_HOST'];

export default defineConfig({
  plugins: [svelte(), tailwindcss()],
  clearScreen: false,
  build: {
    // The page policy refuses data: fonts, and Vite inlines small files as such.
    assetsInlineLimit: 0,
  },
  server: {
    port: 1420,
    strictPort: true,
    host: host ?? false,
    ...(host && { ws: { protocol: 'ws', host, port: 1421 } }),
    watch: {
      ignored: ['**/src-tauri/**'],
    },
  },
});
