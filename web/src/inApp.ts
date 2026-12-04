/** Running in the native app, where the page can reach native code */
export const IN_APP = '__TAURI_INTERNALS__' in window;

/**
 * What the app's native side understands, bumped with its commands and events.
 * The page updates without the app, so check before using anything newer.
 * 0 for builds from before this, and outside the app
 */
export const NATIVE_API: Promise<number> = IN_APP
	? import('./player/bindings').then(({ commands }) =>
			commands.nativeInfo().then(
				(info) => info.api,
				() => 0,
			),
		)
	: Promise.resolve(0);
