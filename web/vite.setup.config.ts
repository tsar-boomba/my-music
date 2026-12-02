import { defineConfig } from 'vite';
import { vanillaExtractPlugin } from '@vanilla-extract/vite-plugin';
import react from '@vitejs/plugin-react';

// The app's bundled setup page, uncompressed since the app serves it itself
export default defineConfig({
	plugins: [react(), vanillaExtractPlugin()],
	build: {
		outDir: '../app/setup',
		emptyOutDir: true,
		rollupOptions: { input: 'setup.html' },
	},
});
