import { defineConfig } from 'vite';

export default defineConfig({
  // Relative base so the site works seamlessly on both
  // https://marcolaux.github.io/mirume/ and the custom domain https://mirume.miniml.net/
  base: './',
  build: {
    outDir: 'dist',
    assetsDir: 'assets',
    emptyOutDir: true,
    sourcemap: false,
  },
});
