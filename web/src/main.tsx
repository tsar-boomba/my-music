import React, { ComponentType, Suspense, lazy } from 'react';
import ReactDOM from 'react-dom/client';
import App from './App.tsx';
import { BrowserRouter, Route, Routes } from 'react-router';
import { Home } from './pages/Home.tsx';
import { preload } from 'swr';
import { apiUrl } from './api/index.ts';
import { Albums } from './pages/Albums.tsx';
import { Album } from './pages/Album.tsx';
import { Artist } from './pages/Artist.tsx';
import { Song } from './pages/Song.tsx';
import { Artists } from './pages/Artists.tsx';
import { TagPage } from './pages/TagPage.tsx';
import { Playlist } from './pages/Playlist.tsx';
import { authFetcher } from './utils/useAuth.ts';
import { libraryFetcher, loadCachedLibrary } from './utils/libraryCache.ts';
import { startupMark } from './utils/startup.ts';

startupMark('script');

// Same keys and fetchers as useAuth and useLibrary, so these requests are reused.
// Their hooks handle failures
preload(apiUrl('/check-auth'), authFetcher).catch(() => {});
preload('/library', libraryFetcher).catch(() => {});

// Pages most visits don't open load when first opened
const page = <K extends string>(load: () => Promise<Record<K, ComponentType>>, name: K) => {
	const Page = lazy(() => load().then((m): { default: ComponentType } => ({ default: m[name] })));
	return (
		<Suspense>
			<Page />
		</Suspense>
	);
};
const settings = page(() => import('./pages/Settings.tsx'), 'Settings');
const stats = page(() => import('./pages/Stats.tsx'), 'Stats');
const login = page(() => import('./pages/Login.tsx'), 'Login');
const importCd = page(() => import('./pages/ImportCd.tsx'), 'ImportCd');

// The saved library first, so the first render can show it
loadCachedLibrary().then(() => {
	startupMark('cached library');
	ReactDOM.createRoot(document.getElementById('root') as HTMLElement).render(
		<React.StrictMode>
			<BrowserRouter>
				<Routes>
					<Route path='/' element={<App />}>
						<Route index element={<Home />} />
						<Route path='albums' element={<Albums />} />
						<Route path='albums/:id' element={<Album />} />
						<Route path='songs/:id' element={<Song />} />
						<Route path='artists' element={<Artists />} />
						<Route path='artists/:id' element={<Artist />} />
						<Route path='tags/:id' element={<TagPage />} />
						<Route path='playlists/:id' element={<Playlist />} />
						<Route path='stats' element={stats} />
						<Route path='settings' element={settings} />
						<Route path='login' element={login} />
						<Route path='import-cd' element={importCd} />
					</Route>
				</Routes>
			</BrowserRouter>
		</React.StrictMode>,
	);
});
