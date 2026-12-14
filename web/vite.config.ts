import { defineConfig } from 'vite';
import { vanillaExtractPlugin } from '@vanilla-extract/vite-plugin';
import react from '@vitejs/plugin-react';
import viteCompression from 'vite-plugin-compression';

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
		mode !== 'app' &&
			viteCompression({
				deleteOriginFile: true,
			}),
	],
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
