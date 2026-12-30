import { Avatar, Box, Button, Center, Group, Loader, SegmentedControl, SimpleGrid, Stack, Text, Title } from '@mantine/core';
import { useState } from 'react';
import { Link, useNavigate, useSearchParams } from 'react-router';
import useSWR from 'swr';
import { apiFetcher } from '../api';
import { TrackList } from '../components/Library/TrackList';
import { useIsMobile } from '../components/Layout/nav';
import * as classes from '../components/Library/Library.css';
import { surface } from '../theme.css';
import { ListenStats } from '../types/ListenStats';
import { useLibrary } from '../utils/maps';
import { PublicListening } from '../components/PublicListening';
import { SharedLinks } from '../components/Sharing/SharedLinks';
import { LoadError } from '../components/LoadError';
import { showError } from '../utils/showError';
import { createPlaylist, updatePlaylist, usePlaylists } from '../utils/playlists';
import { useOnline } from '../utils/online';
import { TbPlaylistAdd } from 'react-icons/tb';

const RANGES = [
	{ label: 'Week', value: '7' },
	{ label: 'Month', value: '30' },
	{ label: 'Year', value: '365' },
	{ label: 'All time', value: 'all' },
];
const TOP_SONGS = 50;
const TOP_ARTISTS = 5;

const minutes = (seconds: number) => (seconds < 60 ? '<1 min' : `${Math.round(seconds / 60).toLocaleString()} min`);

const Tile = ({ value, label }: { value: string; label: string }) => (
	<Box p='md' style={{ background: surface, borderRadius: 'var(--mantine-radius-md)' }}>
		<Text fz={28} fw={700} lh={1.2}>
			{value}
		</Text>
		<Text size='sm' c='dimmed'>
			{label}
		</Text>
	</Box>
);

/** The top songs as a playlist, the same one again each time for a range */
const SaveTop = ({ range, trackIds, loading }: { range: string; trackIds: number[]; loading: boolean }) => {
	const online = useOnline();
	const navigate = useNavigate();
	const { data: playlists } = usePlaylists();
	const [saving, setSaving] = useState(false);
	const name = `Most Played · ${RANGES.find((r) => r.value === range)?.label ?? range}`;

	const save = async () => {
		setSaving(true);
		try {
			const existing = playlists?.find((p) => p.name === name);
			let id = existing?.id;
			if (id != null) await updatePlaylist(id, { trackIds });
			else id = (await createPlaylist({ name, trackIds })).id;
			navigate(`/playlists/${id}`);
		} catch (e) {
			showError(e);
		} finally {
			setSaving(false);
		}
	};

	return (
		<Button
			size='xs'
			variant='light'
			leftSection={<TbPlaylistAdd />}
			loading={saving}
			disabled={!online || !playlists || loading}
			onClick={save}
		>
			{playlists?.some((p) => p.name === name) ? 'Update playlist' : 'Save as playlist'}
		</Button>
	);
};

export const Stats = () => {
	const mobile = useIsMobile();
	const [range, setRange] = useState('30');
	const { library } = useLibrary();
	// An admin looking at someone else's
	const user = useSearchParams()[0].get('user');
	const query = new URLSearchParams();
	if (range !== 'all') query.set('days', range);
	if (user) query.set('user', user);
	const { data: stats, error, isLoading } = useSWR<ListenStats>(
		`/listens/stats${query.size ? `?${query}` : ''}`,
		apiFetcher,
		{ keepPreviousData: true },
	);

	if (error && !stats) return <LoadError error={error} />;

	const header = (
		<Group justify='space-between' gap='sm'>
			{(!mobile || user) && <Title order={mobile ? 4 : 2}>{user ? `${user}'s Stats` : 'Stats'}</Title>}
			<SegmentedControl data={RANGES} value={range} onChange={setRange} fullWidth={mobile} flex={mobile ? 1 : undefined} />
		</Group>
	);

	if (!stats || !library) {
		return (
			<Stack p='md' gap='lg'>
				{header}
				<Center>
					<Loader />
				</Center>
			</Stack>
		);
	}

	const total = stats.tracks.reduce((sum, t) => sum + t.seconds, 0);
	// Songs since removed count toward the total, not the tops
	const known = stats.tracks.flatMap(({ trackId, seconds }) => {
		const track = library.tracks.get(trackId);
		return track ? [{ track, seconds }] : [];
	});
	const byArtist = new Map<number, number>();
	for (const { track, seconds } of known) {
		for (const id of track.artistIds) byArtist.set(id, (byArtist.get(id) ?? 0) + seconds);
	}
	const artists = [...byArtist]
		.sort((a, b) => b[1] - a[1])
		.slice(0, TOP_ARTISTS)
		.flatMap(([id, seconds]) => {
			const artist = library.artists.get(id);
			return artist ? [{ artist, seconds }] : [];
		});
	const top = known.slice(0, TOP_SONGS);
	const seconds = new Map(top.map(({ track, seconds }) => [track.id, seconds]));

	return (
		<Stack p='md' gap='lg'>
			{header}
			<SimpleGrid cols={2}>
				<Tile value={Math.round(total / 60).toLocaleString()} label='Minutes listened' />
				<Tile value={stats.tracks.length.toLocaleString()} label='Songs' />
			</SimpleGrid>
			{!known.length ? (
				<Text c='dimmed'>Nothing listened to yet, songs show up here as you play them</Text>
			) : (
				<>
					<Stack gap='xs'>
						<Title order={4}>Top Artists</Title>
						<Stack gap={0}>
							{artists.map(({ artist, seconds }) => (
								<Link key={artist.id} to={`/artists/${artist.id}`} className={classes.row}>
									<Avatar name={artist.name} color='initials' radius='xl' />
									<Text flex={1} miw={0} truncate>
										{artist.name}
									</Text>
									<Text size='sm' c='dimmed'>
										{minutes(seconds)}
									</Text>
								</Link>
							))}
						</Stack>
					</Stack>
					<Stack gap='xs'>
						<Group justify='space-between'>
							<Title order={4}>Top Songs</Title>
							{/* Only one's own */}
							{!user && <SaveTop range={range} trackIds={top.map((t) => t.track.id)} loading={isLoading} />}
						</Group>
						<TrackList tracks={top.map((t) => t.track)} detail={(track) => minutes(seconds.get(track.id) ?? 0)} />
					</Stack>
				</>
			)}
			{/* Only one's own */}
			{!user && <PublicListening />}
			{!user && <SharedLinks />}
		</Stack>
	);
};
