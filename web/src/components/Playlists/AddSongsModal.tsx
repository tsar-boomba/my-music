import { Button, Center, Checkbox, Group, Loader, ScrollArea, Stack, Text } from '@mantine/core';
import { closeAllModals, openModal } from '@mantine/modals';
import { useState } from 'react';
import { Playlist } from '../../types/Playlist';
import { useLibrary } from '../../utils/maps';
import { searchTracks } from '../../utils/search';
import { SearchBar } from '../SearchBar';
import { addToPlaylist } from '../../utils/playlists';

/** Keeps the list quick on big libraries, search narrows it */
const MAX_SHOWN = 200;

const AddSongsModal = ({ playlist }: { playlist: Playlist }) => {
	const { library } = useLibrary();
	const [query, setQuery] = useState('');
	const [tagIds, setTagIds] = useState<number[]>([]);
	const [picked, setPicked] = useState<number[]>([]);
	const [saving, setSaving] = useState(false);
	const [error, setError] = useState('');

	if (!library) {
		return (
			<Center>
				<Loader />
			</Center>
		);
	}

	const inPlaylist = new Set(playlist.trackIds);
	// Best first, by title with nothing typed
	const results = searchTracks(
		[...library.tracksArray].sort((a, b) => a.title.localeCompare(b.title)),
		library,
		query,
		tagIds,
	);
	const toggle = (id: number) =>
		setPicked((prev) => (prev.includes(id) ? prev.filter((p) => p !== id) : [...prev, id]));

	const add = async () => {
		setSaving(true);
		setError('');
		try {
			await addToPlaylist(playlist.id, picked);
			closeAllModals();
		} catch (e) {
			console.error(e);
			setError(String(e));
		} finally {
			setSaving(false);
		}
	};

	return (
		<Stack gap='xs'>
			<SearchBar
				size='sm'
				query={query}
				onQuery={setQuery}
				tagIds={tagIds}
				onTagIds={setTagIds}
				tags={library.tagsArray}
			/>
			<ScrollArea.Autosize mah='50vh'>
				<Stack gap='xs'>
					{results.slice(0, MAX_SHOWN).map((track) => {
						const artists = track.artistIds.flatMap((id) => library.artists.get(id)?.name ?? []);
						return (
							<Checkbox
								key={track.id}
								checked={picked.includes(track.id)}
								onChange={() => toggle(track.id)}
								label={track.title}
								description={[artists.join(', '), inPlaylist.has(track.id) && 'already in playlist']
									.filter(Boolean)
									.join(' · ')}
							/>
						);
					})}
					{results.length > MAX_SHOWN && (
						<Text size='sm' c='dimmed'>
							{results.length - MAX_SHOWN} more, search to narrow it down
						</Text>
					)}
				</Stack>
			</ScrollArea.Autosize>
			{error && <Text c='red'>{error}</Text>}
			<Group justify='center'>
				<Button variant='light' color='gray' disabled={saving} onClick={() => closeAllModals()}>
					Cancel
				</Button>
				<Button loading={saving} disabled={!picked.length} onClick={add}>
					Add {picked.length} Songs
				</Button>
			</Group>
		</Stack>
	);
};

export const openAddSongs = (playlist: Playlist) =>
	openModal({ title: `Add to ${playlist.name}`, children: <AddSongsModal playlist={playlist} /> });
