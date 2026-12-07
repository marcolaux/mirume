import { defineConfig } from 'vite';

export default defineConfig({
  // Relative base so the site works seamlessly on both
  // https://marcolaux.github.io/mirume/ and the custom domain https://mirume.miniml.net/
  base: './',
  plugins: [
    {
      name: 'dev-csp-relax',
      apply: 'serve',
      transformIndexHtml(html) {
        return html.replace("connect-src 'none'", "connect-src 'self' ws: wss:");
      },
    },
  ],
  build: {
    outDir: 'dist',
    assetsDir: 'assets',
    emptyOutDir: true,
    sourcemap: false,
  },
});
