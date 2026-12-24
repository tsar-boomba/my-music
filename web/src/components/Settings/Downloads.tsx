import { ActionIcon, Button, Group, Loader, NumberInput, SegmentedControl, Stack, Switch, Text } from '@mantine/core';
import { useEffect, useState } from 'react';
import { TbX } from 'react-icons/tb';
import { NATIVE_API } from '../../inApp';
import { useLibrary } from '../../utils/maps';
import { useOnline } from '../../utils/online';
import { usePlaylists } from '../../utils/playlists';
import { confirmRemoveDownload } from '../DownloadButton';
import { Pin, downloadSize, formatSize, isPinned, setOriginals, setPinned, setTop, syncDownloads, useDownloads } from '../../utils/downloads';

/** How much of what's streamed is kept. Nothing in apps from before it could change */
const StreamedSongs = () => {
	const [size, setSize] = useState<{ used: number; max: number } | null>(null);
	const [gb, setGb] = useState<number | string>('');
	const [error, setError] = useState('');

	const load = async () => {
		if ((await NATIVE_API) < 5) return;
		const { commands } = await import('../../player/bindings');
		const size = await commands.songCache();
		setSize(size);
		setGb(Math.round(size.max / 1e9));
	};
	useEffect(() => {
		load().catch(console.error);
	}, []);
	if (!size) return null;

	const save = async () => {
		setError('');
		try {
			const { commands } = await import('../../player/bindings');
			await commands.setSongCache(Number(gb));
			await load();
		} catch (e) {
			setError(e instanceof Error ? e.message : String(e));
		}
	};
	const changed = gb !== '' && Number(gb) !== Math.round(size.max / 1e9);

	return (
		<Stack gap={4} mt='sm' align='center'>
			<Group align='end' gap='xs'>
				<NumberInput
					label='Keep streamed songs, up to (GB)'
					min={1}
					max={1000}
					allowDecimal={false}
					value={gb}
					onChange={setGb}
				/>
				<Button variant='light' disabled={!changed} onClick={save}>
					Save
				</Button>
			</Group>
			<Text size='sm' c='dimmed' ta='center'>
				{formatSize(size.used)} kept. Songs you've played start again without downloading, the ones played longest ago go first
			</Text>
			{error && (
				<Text size='sm' c='red'>
					{error}
				</Text>
			)}
		</Stack>
	);
};

/** The most played and newest songs, for when it's offline unexpectedly. Not in apps from before it */
const TopSongs = ({ on, waiting }: { on: boolean; waiting: number }) => {
	const [knows, setKnows] = useState(false);
	useEffect(() => void NATIVE_API.then((api) => setKnows(api >= 6)), []);
	if (!knows) return null;
	return (
		<Switch
			label='Always keep my top songs on this device'
			description={
				on && waiting
					? `${waiting} ${waiting === 1 ? 'song is' : 'songs are'} waiting for Wi-Fi`
					: 'Your 100 most played and the 50 newest, downloaded on Wi-Fi'
			}
			checked={on}
			onChange={(e) =>
				e.currentTarget.checked
					? setTop(true).catch(console.error)
					: confirmRemoveDownload('your top songs', () => setTop(false))
			}
		/>
	);
};

/** What's kept on this device. Only in the app */
export const Downloads = () => {
	const { status, ids } = useDownloads();
	const { library } = useLibrary();
	const { data: playlists } = usePlaylists();
	const online = useOnline();
	const [error, setError] = useState('');
	// The app serves the page, so it's the app that knows the server
	const [server, setServer] = useState(location.host);
	useEffect(() => {
		import('../../player/bindings')
			.then(({ commands }) => commands.currentServer())
			.then((setup) => setup.server && setServer(new URL(setup.server).host))
			.catch(() => {});
	}, []);
	if (!status) return null;

	const changeServer = async () => {
		setError('');
		try {
			const { commands } = await import('../../player/bindings');
			await commands.changeServer();
		} catch {
			setError('Update the app to change servers');
		}
	};

	const wholeLibrary = isPinned(status, { type: 'library' });
	const name = (pin: Pin) => {
		if (pin.type === 'album') return library?.albums.get(pin.id)?.title ?? 'An album';
		if (pin.type === 'playlist') return playlists?.find((p) => p.id === pin.id)?.name ?? 'A playlist';
		if (pin.type === 'track') return library?.tracks.get(pin.id)?.title ?? 'A song';
		return 'Whole library';
	};
	const kept = status.pins.filter((p) => p.type !== 'library');

	// Sizes, so it's clear what downloading takes
	const all = library?.tracksArray ?? [];
	const tracksOf = (pin: Pin) =>
		pin.type === 'library'
			? all
			: pin.type === 'album'
				? all.filter((t) => t.albumId === pin.id)
				: pin.type === 'track'
					? all.filter((t) => t.id === pin.id)
					: (playlists?.find((p) => p.id === pin.id)?.trackIds ?? []).flatMap((id) => library?.tracks.get(id) ?? []);
	const keptTracks = status.pins.flatMap(tracksOf);
	const libraryLeft = downloadSize(all, status.originals, ids);
	const keptAs = (originals: boolean) => (keptTracks.length ? ` · ${formatSize(downloadSize(keptTracks, originals))}` : '');

	return (
		<Stack align='center' p='md' maw={500} mx='auto'>
			<Group gap='xs'>
				<Text c='dimmed'>{online ? `Connected to ${server}` : `Can't reach ${server}`}</Text>
				<Button size='xs' variant='light' color='gray' onClick={changeServer}>
					Change Server
				</Button>
			</Group>
			<Group gap='xs'>
				{status.syncing && <Loader size='xs' />}
				<Text>
					{status.done} of {status.wanted} songs on this device · {formatSize(status.bytes)}
				</Text>
			</Group>
			{status.error && (
				<Text size='sm' c='red' ta='center'>
					{status.error}
				</Text>
			)}
			<Switch
				label='Download the whole library'
				description={!wholeLibrary && libraryLeft ? `About ${formatSize(libraryLeft)} more` : undefined}
				checked={wholeLibrary}
				onChange={(e) =>
					e.currentTarget.checked
						? setPinned({ type: 'library' }, true).catch(console.error)
						: confirmRemoveDownload('the whole library', () => setPinned({ type: 'library' }, false))
				}
			/>
			{!wholeLibrary && <TopSongs on={status.top} waiting={status.waiting} />}
			<Text mt='sm'>Download songs as</Text>
			<SegmentedControl
				value={status.originals ? 'original' : 'opus'}
				onChange={(v) => setOriginals(v === 'original').catch(console.error)}
				data={[
					{ value: 'opus', label: `Opus${keptAs(false)}` },
					{ value: 'original', label: `Original${keptAs(true)}` },
				]}
			/>
			<Text size='sm' c='dimmed' ta='center'>
				Sizes are for what's kept. Opus is much smaller. Originals are lossless when uploaded that way, songs without opus are always
				downloaded as originals
			</Text>
			<StreamedSongs />
			{!!kept.length && (
				<Stack gap={4} w='100%' mt='sm'>
					<Text fw={600}>Kept</Text>
					{kept.map((pin) => (
						<Group key={`${pin.type}-${'id' in pin ? pin.id : ''}`} justify='space-between' wrap='nowrap'>
							<Text truncate>
								{name(pin)}{' '}
								<Text span size='sm' c='dimmed'>
									{pin.type === 'track' ? 'song' : pin.type} · {formatSize(downloadSize(tracksOf(pin), status.originals))}
								</Text>
							</Text>
							<ActionIcon
								variant='subtle'
								color='gray'
								aria-label='Remove download'
								onClick={() => confirmRemoveDownload(name(pin), () => setPinned(pin, false))}
							>
								<TbX />
							</ActionIcon>
						</Group>
					))}
				</Stack>
			)}
			{!status.pins.length && (
				<Text size='sm' c='dimmed' ta='center'>
					Download albums and playlists from their pages to play them without a connection
				</Text>
			)}
			{error && (
				<Text size='sm' c='red'>
					{error}
				</Text>
			)}
			<Button variant='light' color='gray' size='xs' loading={status.syncing} onClick={() => syncDownloads().catch(console.error)}>
				Check for changes
			</Button>
		</Stack>
	);
};
