import useSWR, { mutate } from 'swr';
import { apiSend } from '../api';
import { saved, savedFetcher } from './saved';
import { Playlist } from '../types/Playlist';
import { PlaylistInput } from '../types/PlaylistInput';
import { RecentPlay } from '../types/RecentPlay';
import { isOnline } from './online';

export const usePlaylists = () =>
	useSWR<Playlist[]>('/playlists', savedFetcher, { fallbackData: saved('/playlists') });

export const useRecentPlays = () =>
	useSWR<RecentPlay[]>('/plays/recent', savedFetcher, { fallbackData: saved('/plays/recent') });

/** After the server changed them, like a song deleted from them */
export const refreshPlaylists = () => mutate('/playlists');
const refresh = refreshPlaylists;

export const createPlaylist = async (input: PlaylistInput) => {
	const playlist = await apiSend<Playlist>('/playlists', 'POST', input);
	await refresh();
	return playlist;
};

/** Shows the change right away, the server's answer replaces it */
export const updatePlaylist = async (id: number, input: PlaylistInput) => {
	await mutate<Playlist[]>(
		'/playlists',
		async () => {
			await apiSend<Playlist>(`/playlists/${id}`, 'PATCH', input);
			return undefined;
		},
		{
			optimisticData: (current) =>
				current?.map((p) =>
					p.id === id
						? {
								...p,
								name: input.name?.trim() || p.name,
								trackIds: input.trackIds ?? p.trackIds,
								radio: input.radio ?? p.radio,
								radioShuffle: input.radioShuffle ?? p.radioShuffle,
							}
						: p,
				) ?? [],
			rollbackOnError: true,
			populateCache: false,
			revalidate: true,
		},
	);
};

export const addToPlaylist = async (id: number, trackIds: number[]) => {
	await apiSend<Playlist>(`/playlists/${id}/tracks`, 'POST', { trackIds });
	await refresh();
};

export const deletePlaylist = async (id: number) => {
	await apiSend(`/playlists/${id}`, 'DELETE');
	await refresh();
};

export const recordPlay = async (trackId: number) => {
	// The native player's listens are kept for later, these are only for the recent list
	if (!isOnline()) return;
	await apiSend('/plays', 'POST', { trackId });
	await mutate('/plays/recent');
};
