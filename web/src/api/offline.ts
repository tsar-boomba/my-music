/** The app's bundled copy of the web app reads what's downloaded, not the server */
const SAVED: Record<string, string> = {
	'/library': 'library',
	'/playlists': 'playlists',
	'/check-auth': 'user',
};

export const offlineFetch = async <T>(path: string): Promise<T> => {
	if (path === '/plays/recent') return [] as T;
	const name = SAVED[path];
	if (!name) throw new Error("Not available offline");
	const { commands } = await import('../player/bindings');
	const data = await commands.offlineData(name);
	if (data == null) throw new Error('Nothing downloaded');
	const parsed = JSON.parse(data);
	// Changes need the server
	return (name === 'user' ? { ...parsed, admin: false } : parsed) as T;
};

/** Saved covers, served by the app */
export const offlineCoverUrl = (assetId: number) =>
	`${/Windows|Android/.test(navigator.userAgent) ? 'http://offline.localhost' : 'offline://localhost'}/cover/${assetId}`;
