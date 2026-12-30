import { defineConfig, type ViteDevServer } from 'vite';
import { vanillaExtractPlugin } from '@vanilla-extract/vite-plugin';
import react from '@vitejs/plugin-react';
import viteCompression from 'vite-plugin-compression';

/** Shared links have their own page. Built, the server fills it in */
const share = {
	name: 'share',
	configureServer: (server: ViteDevServer) => {
		server.middlewares.use((req, _, next) => {
			if (req.url?.startsWith('/share/')) req.url = '/share.html';
			next();
		});
	},
};

/** When it was built, so the app can tell which of its copies of the pages is newer */
const built = {
	name: 'built',
	transformIndexHtml: () => [
		{ tag: 'meta', attrs: { name: 'built', content: String(Date.now()) }, injectTo: 'head' as const },
	],
};

// https://vitejs.dev/config/
// `--mode app` is the copy bundled in the app for offline, which it serves itself uncompressed
export default defineConfig(({ mode }) => ({
	plugins: [
		react(),
		vanillaExtractPlugin(),
		built,
		share,
		mode !== 'app' &&
			viteCompression({
				deleteOriginFile: true,
			}),
	],
	build: {
		// Links open in a browser, the app has no use for their page
		rollupOptions: { input: mode === 'app' ? ['index.html'] : ['index.html', 'share.html'] },
	},
	server: {
		// Set by `tauri ios dev`, so the phone can reach this
		host: process.env.TAURI_DEV_HOST || undefined,
		proxy: {
			'/api': {
				target: 'http://127.0.0.1:8013',
				changeOrigin: true,
				ws: true,
			}
		}
	}
}));
