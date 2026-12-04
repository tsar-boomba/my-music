import { defineConfig } from 'vite';
import { vanillaExtractPlugin } from '@vanilla-extract/vite-plugin';
import react from '@vitejs/plugin-react';

// The app's bundled setup page, next to the offline copy of the web app.
// Uncompressed since the app serves it itself
export default defineConfig({
	plugins: [react(), vanillaExtractPlugin()],
	build: {
		outDir: '../app/dist',
		emptyOutDir: false,
		rollupOptions: { input: 'setup.html' },
	},
});
