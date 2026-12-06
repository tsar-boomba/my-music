import { IN_APP } from '../inApp';

const marked = new Set<string>();

/** How long starting took to get somewhere, once each, in the app's log too */
export const startupMark = (what: string) => {
	if (marked.has(what)) return;
	marked.add(what);
	const ms = performance.now();
	console.info(`startup: ${what} at ${Math.round(ms)}ms`);
	if (IN_APP) {
		import('../player/bindings')
			.then(({ commands }) => commands.pageTiming(what, ms))
			.catch(() => {});
	}
};
