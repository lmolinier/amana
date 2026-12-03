# Amana web interface (Vue 3 + Vite)

The page served by `amanad --web`. The build goes to `../dist` and is **committed**, so that
`cargo build` needs no Node.js; CI rebuilds it and fails if it differs from what is committed.

```sh
npm ci
npm run build      # refresh ../dist (commit it with the sources)
npm run dev        # hot reload; proxies /api to a daemon started with --web 127.0.0.1:7680
```

Values coming from the node are rendered with Vue's text interpolation (escaped): never use
`v-html`. The strict Content-Security-Policy (no inline script, no `eval`) relies on the
templates being precompiled by Vite.

Icons, logos and the web manifest in `public/` are copies of `assets/brand/web` and
`assets/brand/logo`; the colours are imported from `assets/brand/tokens/colors.css`. Vite copies
`public/` into `../dist`, from where the daemon serves it.
