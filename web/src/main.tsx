import React from 'react';
import ReactDOM from 'react-dom/client';
import App from './App.tsx';
import { BrowserRouter, Route, Routes } from 'react-router';
import { Home } from './pages/Home.tsx';
import { preload } from 'swr';
import { apiFetcher } from './api/index.ts';
import { Settings } from './pages/Settings.tsx';
import { Stats } from './pages/Stats.tsx';
import { Login } from './pages/Login.tsx';
import { Albums } from './pages/Albums.tsx';
import { Album } from './pages/Album.tsx';
import { Artist } from './pages/Artist.tsx';
import { Artists } from './pages/Artists.tsx';
import { TagPage } from './pages/TagPage.tsx';
import { Playlist } from './pages/Playlist.tsx';

preload('/check-auth', apiFetcher);
preload('/library', apiFetcher);

ReactDOM.createRoot(document.getElementById('root') as HTMLElement).render(
	<React.StrictMode>
		<BrowserRouter>
			<Routes>
				<Route path='/' element={<App />}>
					<Route index element={<Home />} />
					<Route path='albums' element={<Albums />} />
					<Route path='albums/:id' element={<Album />} />
					<Route path='artists' element={<Artists />} />
					<Route path='artists/:id' element={<Artist />} />
					<Route path='tags/:id' element={<TagPage />} />
					<Route path='playlists/:id' element={<Playlist />} />
					<Route path='stats' element={<Stats />} />
					<Route path='settings' element={<Settings />} />
					<Route path='login' element={<Login />} />
				</Route>
			</Routes>
		</BrowserRouter>
	</React.StrictMode>,
);
