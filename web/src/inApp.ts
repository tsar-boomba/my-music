/** Running in the native app, where the page can reach native code */
export const IN_APP = '__TAURI_INTERNALS__' in window;

/** The app's bundled copy, playing what's downloaded without the server */
export const OFFLINE =
	IN_APP &&
	(location.protocol === 'tauri:' ||
		location.hostname === 'tauri.localhost' ||
		new URLSearchParams(location.search).has('offline'));

/**
 * What the app's native side understands, bumped with its commands and events.
 * The page updates without the app, so check before using anything newer.
 * 0 outside the app
 */
export const NATIVE_API: Promise<number> = IN_APP
	? import('./player/bindings').then(({ commands }) =>
			commands.nativeInfo().then(
				(info) => info.api,
				() => 0,
			),
		)
	: Promise.resolve(0);

/** The app can import CDs, only on desktop and in builds that know how */
export const NATIVE_CD: Promise<boolean> = IN_APP
	? import('./player/bindings').then(({ commands }) =>
			commands.nativeInfo().then(
				(info) => !!info.cd,
				() => false,
			),
		)
	: Promise.resolve(false);
