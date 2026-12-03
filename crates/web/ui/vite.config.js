import { defineConfig } from 'vite';
import vue from '@vitejs/plugin-vue';

// The build is embedded in the `amanad` binary: fixed file names (no hashes), one script and one
// stylesheet. `npm run dev` proxies the API to a daemon started with `--web 127.0.0.1:7680`.
export default defineConfig({
  plugins: [vue()],
  build: {
    outDir: '../dist',
    emptyOutDir: true,
    cssCodeSplit: false,
    modulePreload: false,
    rollupOptions: {
      output: {
        entryFileNames: 'app.js',
        chunkFileNames: 'app-[name].js',
        assetFileNames: 'app[extname]',
        inlineDynamicImports: true,
      },
    },
  },
  server: { proxy: { '/api': 'http://127.0.0.1:7680' } },
});
