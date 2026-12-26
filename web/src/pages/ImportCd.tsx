import {
	ActionIcon,
	Anchor,
	Badge,
	Box,
	Button,
	Center,
	Checkbox,
	FileButton,
	Group,
	Image,
	Loader,
	NumberInput,
	Progress,
	SegmentedControl,
	Stack,
	TagsInput,
	Text,
	TextInput,
	Title,
	Tooltip,
	UnstyledButton,
} from '@mantine/core';
import { useEffect, useMemo, useRef, useState } from 'react';
import { TbDisc, TbLanguage } from 'react-icons/tb';
import { useNavigate } from 'react-router';
import { uploadAlbumCover } from '../api';
import { useIsMobile } from '../components/Layout/nav';
import * as classes from '../components/Library/Library.css';
import type { CdAlbum, CdDisc, CdImportStatus, CdName, CdStage, CdTrackStatus } from '../player/bindings';
import { formatSeconds } from '../components/Playback/Playback';
import { commands, events } from '../player/bindings';
import { surface } from '../theme.css';
import { useAuth } from '../utils/useAuth';
import { useLibrary } from '../utils/maps';

/** A name as shown: the disc's own or the English one, edited or not */
type Picked = { name: CdName; latin: boolean; value: string };
type PickedList = { names: CdName[]; latin: boolean; value: string[] };
type TrackForm = { number: number; seconds: number; on: boolean; title: Picked; artists: PickedList };
type Form = { releaseId: string | null; title: Picked; artists: PickedList; year: number | null; tracks: TrackForm[] };

const pick = (name: CdName, latin: boolean) => (latin && name.latin) || name.original;
const picked = (name: CdName, latin: boolean): Picked => ({ name, latin, value: pick(name, latin) });
const pickedList = (names: CdName[], latin: boolean): PickedList => ({
	names,
	latin,
	value: names.map((n) => pick(n, latin)),
});
// Edited ones stay
const switched = (p: Picked, latin: boolean): Picked =>
	p.value === pick(p.name, p.latin) ? picked(p.name, latin) : { ...p, latin };
const switchedList = (p: PickedList, latin: boolean): PickedList =>
	p.value.join('\n') === pickedList(p.names, p.latin).value.join('\n') ? pickedList(p.names, latin) : { ...p, latin };
const plain = (original: string): CdName => ({ original, latin: null, guess: false, source: null });

const fromRelease = (album: CdAlbum, latin: boolean): Form => ({
	releaseId: album.releaseId,
	title: picked(album.title, latin),
	artists: pickedList(album.artist.artists, latin),
	year: album.year,
	tracks: album.tracks.map((t) => ({
		number: t.number,
		seconds: t.seconds,
		on: true,
		title: picked(t.title, latin),
		artists: pickedList(t.artist.artists, latin),
	})),
});

/** For discs MusicBrainz doesn't know */
const blank = (disc: CdDisc): Form => ({
	releaseId: null,
	title: picked(plain(''), false),
	artists: pickedList([], false),
	year: null,
	tracks: disc.tracks.map((t) => ({
		number: t.number,
		seconds: t.seconds,
		on: true,
		title: picked(plain(`Track ${t.number}`), false),
		artists: pickedList([], false),
	})),
});

const length = (seconds: number) =>
	`${Math.floor(seconds / 60)}:${String(Math.floor(seconds % 60)).padStart(2, '0')}`;

const STAGES: Record<CdStage, string> = {
	waiting: 'Waiting',
	ripping: 'Reading',
	uploading: 'Uploading',
	added: 'Added',
	failed: 'Failed',
};

/** How a track's reading goes, or went. Older apps only say how far */
const trackState = (t: CdTrackStatus) => {
	if (t.stage === 'ripping') {
		if (t.read == null || !t.seconds) return `Reading ${Math.round(t.progress * 100)}%`;
		const speed = t.speed ? ` · ${t.speed.toFixed(1)}x` : '';
		return `${formatSeconds(t.read)} / ${formatSeconds(t.seconds)}${speed}`;
	}
	if (t.took && t.seconds && t.stage !== 'failed') {
		const took = t.took < 60 ? `${Math.round(t.took)}s` : formatSeconds(t.took);
		return `${STAGES[t.stage]} · read in ${took}, ${(t.seconds / t.took).toFixed(1)}x`;
	}
	return STAGES[t.stage];
};

/** Switches one field between the disc's own name and the English one */
const LatinToggle = ({ names, latin, onChange }: { names: CdName[]; latin: boolean; onChange: (latin: boolean) => void }) => {
	const has = names.filter((n) => n.latin);
	if (!has.length) return null;
	const guess = latin && has.some((n) => n.guess);
	const sources = [...new Set(has.map((n) => n.source).filter(Boolean))].join(', ');
	return (
		<Group gap={4} wrap='nowrap'>
			{guess && (
				<Badge size='xs' color='yellow' variant='light'>
					Guess
				</Badge>
			)}
			<Tooltip label={latin ? `English, from ${sources}` : 'As on the disc'}>
				<ActionIcon
					size='sm'
					variant={latin ? 'light' : 'subtle'}
					color='gray'
					aria-label={latin ? 'Show the original' : 'Show in English'}
					onClick={() => onChange(!latin)}
				>
					<TbLanguage size={14} />
				</ActionIcon>
			</Tooltip>
		</Group>
	);
};

const Progressing = ({ status, cover }: { status: CdImportStatus; cover: File | null }) => {
	const navigate = useNavigate();
	const { mutate } = useLibrary();
	const added = status.tracks.filter((t) => t.stage === 'added').length;
	const coverSent = useRef<number | null>(null);

	// Songs show up in the library as they're added
	useEffect(() => {
		if (added) mutate();
	}, [added, mutate]);
	// A cover chosen here goes on once the album exists. Another disc's
	// album keeps its own
	useEffect(() => {
		if (!cover || !status.albumId || status.joined || coverSent.current === status.albumId) return;
		coverSent.current = status.albumId;
		uploadAlbumCover(status.albumId, cover).then(() => mutate(), console.error);
	}, [cover, status.albumId, status.joined, mutate]);

	return (
		<Stack gap='sm'>
			<Group justify='space-between'>
				<Text fw={600} truncate>
					{status.title}
				</Text>
				{status.running ? (
					<Button size='xs' variant='light' color='gray' onClick={() => commands.cdCancel()}>
						Stop
					</Button>
				) : (
					status.albumId != null && (
						<Button size='xs' onClick={() => navigate(`/albums/${status.albumId}`)}>
							Open Album
						</Button>
					)
				)}
			</Group>
			{status.joined && (
				<Text size='sm' c='dimmed'>
					Adding to the album another disc of this release made.
				</Text>
			)}
			{status.error && <Text c='red'>{status.error}</Text>}
			<Stack gap={0}>
				{status.tracks.map((t) => (
					<Box key={t.number} className={classes.item}>
						<Group justify='space-between' wrap='nowrap' gap='sm'>
							<Text size='sm' truncate>
								{t.number}. {t.title}
							</Text>
							<Text size='sm' c={t.stage === 'failed' ? 'red' : 'dimmed'} style={{ flexShrink: 0 }}>
								{trackState(t)}
							</Text>
						</Group>
						{t.stage === 'ripping' && <Progress size='xs' mt={4} value={t.progress * 100} />}
						{t.error && (
							<Text size='xs' c='red'>
								{t.error}
							</Text>
						)}
					</Box>
				))}
			</Stack>
		</Stack>
	);
};

export const ImportCd = () => {
	useAuth({ admin: true });
	const mobile = useIsMobile();
	const [drive, setDrive] = useState<string | null>(null);
	const [noDisc, setNoDisc] = useState(false);
	const [disc, setDisc] = useState<CdDisc | null>(null);
	const [release, setRelease] = useState<CdAlbum | null>(null);
	const [form, setForm] = useState<Form | null>(null);
	const [latin, setLatin] = useState(true);
	const [useCover, setUseCover] = useState(true);
	const [cover, setCover] = useState<File | null>(null);
	const [status, setStatus] = useState<CdImportStatus | null>(null);
	const [busy, setBusy] = useState('');
	const [error, setError] = useState('');

	// An import already going, and how it goes
	useEffect(() => {
		commands.cdImportStatus().then((s) => s.running && setStatus(s), console.error);
		const unlisten = events.cdImportUpdate.listen((e) => setStatus(e.payload));
		return () => {
			unlisten.then((stop) => stop());
		};
	}, []);

	const importing = !!status;
	// Waits for a disc
	useEffect(() => {
		if (drive || importing) return;
		let stopped = false;
		const look = async () => {
			try {
				const found = (await commands.cdDrives()).find((d) => d.hasAudioCd);
				if (stopped) return;
				setNoDisc(!found);
				if (found) setDrive(found.path);
			} catch (e) {
				setError(String(e));
			}
		};
		look();
		const timer = setInterval(look, 3000);
		return () => {
			stopped = true;
			clearInterval(timer);
		};
	}, [drive, importing]);

	const run = async (what: string, f: () => Promise<void>) => {
		setBusy(what);
		setError('');
		try {
			await f();
		} catch (e) {
			setError(String(e));
		} finally {
			setBusy('');
		}
	};

	const chooseRelease = (id: string) =>
		run('Getting the names…', async () => {
			const album = await commands.cdRelease(id);
			setRelease(album);
			setForm(fromRelease(album, latin));
		});

	// Read the disc once there is one
	useEffect(() => {
		if (!drive || disc) return;
		run('Reading the disc and looking it up…', async () => {
			const read = await commands.cdDisc(drive);
			setDisc(read);
			if (read.lookupError) setError(`Couldn't ask MusicBrainz: ${read.lookupError}`);
			if (!read.releases.length) setForm(blank(read));
			else if (read.releases.length === 1 && read.releases[0].exact) {
				const album = await commands.cdRelease(read.releases[0].id);
				setRelease(album);
				setForm(fromRelease(album, latin));
			}
		});
		// Only for a new disc
	}, [drive, disc]);

	const reset = () => {
		setDrive(null);
		setDisc(null);
		setRelease(null);
		setForm(null);
		setCover(null);
		setStatus(null);
		setError('');
	};

	// Out with this disc, then wait for the next
	const another = () =>
		run('Ejecting…', async () => {
			const ejected = drive ? commands.cdEject(drive).then(() => '', String) : Promise.resolve('');
			const failed = await ejected;
			reset();
			if (failed) setError(`${failed}. Eject the disc yourself.`);
		});

	const setAll = (on: boolean) => {
		setLatin(on);
		if (!form) return;
		setForm({
			...form,
			title: switched(form.title, on),
			artists: switchedList(form.artists, on),
			tracks: form.tracks.map((t) => ({
				...t,
				title: switched(t.title, on),
				artists: switchedList(t.artists, on),
			})),
		});
	};

	const start = () =>
		form &&
		run('Starting…', async () => {
			const mbCover = !!release?.coverUrl && useCover && !cover;
			await commands.cdImport({
				releaseId: form.releaseId,
				title: form.title.value.trim(),
				artists: form.artists.value,
				year: form.year,
				cover: mbCover,
				tracks: form.tracks
					.filter((t) => t.on)
					.map((t) => ({ number: t.number, title: t.title.value.trim(), artists: t.artists.value })),
			});
		});

	const header = (
		<Group justify='space-between'>
			{!mobile && <Title order={2}>Import CD</Title>}
			{(drive || status) && !status?.running && (
				<Button size='xs' variant='light' color='gray' onClick={status ? another : reset} loading={busy === 'Ejecting…'}>
					{status ? 'Import Another' : 'Read Again'}
				</Button>
			)}
		</Group>
	);

	const chosenUrl = useMemo(() => cover && URL.createObjectURL(cover), [cover]);
	useEffect(() => () => {
		if (chosenUrl) URL.revokeObjectURL(chosenUrl);
	}, [chosenUrl]);

	if (status) {
		return (
			<Stack p='md' gap='lg'>
				{header}
				<Progressing status={status} cover={cover} />
			</Stack>
		);
	}

	const coverSrc = chosenUrl ?? (useCover ? release?.coverUrl : null);
	const chosen = form?.tracks.filter((t) => t.on).length ?? 0;

	return (
		<Stack p='md' gap='lg'>
			{header}
			{error && <Text c='red'>{error}</Text>}
			{busy ? (
				<Group gap='sm'>
					<Loader size='sm' />
					<Text c='dimmed'>{busy}</Text>
				</Group>
			) : !drive ? (
				<Center py='xl'>
					<Stack align='center' gap='xs'>
						<TbDisc size={40} />
						<Text c='dimmed'>{noDisc ? 'Put a CD in the drive' : 'Looking for a drive…'}</Text>
					</Stack>
				</Center>
			) : (
				disc &&
				!form && (
					<Stack gap='xs'>
						<Text>This disc is on MusicBrainz as:</Text>
						{disc.releases.map((r) => (
							<UnstyledButton key={r.id} className={classes.row} onClick={() => chooseRelease(r.id)}>
								<Box flex={1} miw={0}>
									<Text fw={600} truncate>
										{r.title}
									</Text>
									<Text size='sm' c='dimmed' truncate>
										{[
											r.artist,
											r.date,
											r.country,
											r.label,
											r.catalogNumber,
											r.discCount > 1 && `disc ${r.discNumber} of ${r.discCount}`,
										]
											.filter(Boolean)
											.join(' · ')}
									</Text>
								</Box>
								{!r.exact && (
									<Badge size='sm' variant='light' color='gray'>
										Similar
									</Badge>
								)}
							</UnstyledButton>
						))}
						<UnstyledButton
							className={classes.row}
							onClick={() => {
								setRelease(null);
								setForm(blank(disc));
							}}
						>
							<Box flex={1} miw={0}>
								<Text fw={600}>None of these</Text>
								<Text size='sm' c='dimmed'>
									Fill in what it is yourself
								</Text>
							</Box>
						</UnstyledButton>
					</Stack>
				)
			)}
			{form && disc && !busy && (
				<>
					{form.releaseId ? (
						<Group gap='xs'>
							<Text size='sm' c='dimmed'>
								From MusicBrainz.
							</Text>
							<Anchor component='button' size='sm' onClick={() => setForm(null)}>
								Wrong album?
							</Anchor>
						</Group>
					) : (
						<Text size='sm' c='dimmed'>
							{disc.releases.length ? 'Filling it in yourself. ' : `${disc.lookupError ? '' : "MusicBrainz doesn't know this disc, "}fill in what it is. `}
							{!!disc.releases.length && (
								<Anchor component='button' size='sm' onClick={() => setForm(null)}>
									Back to MusicBrainz's
								</Anchor>
							)}
							{!!disc.releases.length && disc.submitUrl && ' · '}
							{disc.submitUrl && (
								<Anchor href={disc.submitUrl} target='_blank' size='sm'>
									Add it to MusicBrainz
								</Anchor>
							)}
						</Text>
					)}
					<Group align='flex-start' gap='lg'>
						<Stack gap={6} align='center'>
							<Box w={160} style={{ background: surface, borderRadius: 'var(--mantine-radius-md)', overflow: 'hidden' }}>
								{coverSrc ? (
									<Image src={coverSrc} w={160} />
								) : (
									<Center h={160}>
										<TbDisc size={40} />
									</Center>
								)}
							</Box>
							<FileButton onChange={setCover} accept='image/jpeg,image/png,image/webp'>
								{(props) => (
									<Button {...props} size='xs' variant='light' color='gray'>
										{coverSrc ? 'Change Cover' : 'Choose Cover'}
									</Button>
								)}
							</FileButton>
							{release?.coverUrl && !cover && (
								<Checkbox size='xs' label='Use this cover' checked={useCover} onChange={(e) => setUseCover(e.currentTarget.checked)} />
							)}
						</Stack>
						<Stack gap='xs' flex={1} miw={240}>
							{release && (
								<SegmentedControl
									size='xs'
									data={[
										{ label: 'English', value: 'latin' },
										{ label: 'As on the disc', value: 'original' },
									]}
									value={latin ? 'latin' : 'original'}
									onChange={(v) => setAll(v === 'latin')}
								/>
							)}
							<TextInput
								label='Album'
								value={form.title.value}
								onChange={(e) => setForm({ ...form, title: { ...form.title, value: e.target.value } })}
								rightSectionWidth={70}
								rightSection={
									<LatinToggle
										names={[form.title.name]}
										latin={form.title.latin}
										onChange={(on) => setForm({ ...form, title: picked(form.title.name, on) })}
									/>
								}
							/>
							<Group align='flex-end' gap='xs' wrap='nowrap'>
								<TagsInput
									splitChars={[]}
									flex={1}
									label='Album Artists'
									value={form.artists.value}
									onChange={(value) => setForm({ ...form, artists: { ...form.artists, value } })}
								/>
								<Box pb={6}>
									<LatinToggle
										names={form.artists.names}
										latin={form.artists.latin}
										onChange={(on) => setForm({ ...form, artists: pickedList(form.artists.names, on) })}
									/>
								</Box>
							</Group>
							<NumberInput
								label='Year'
								hideControls
								w={120}
								value={form.year ?? ''}
								onChange={(v) => setForm({ ...form, year: typeof v === 'number' ? v : null })}
							/>
						</Stack>
					</Group>
					<Stack gap={0}>
						{form.tracks.map((t, i) => {
							const set = (track: TrackForm) =>
								setForm({ ...form, tracks: form.tracks.map((other, j) => (j === i ? track : other)) });
							return (
								<Group key={t.number} className={classes.item} gap='sm' wrap='nowrap' align='flex-start'>
									<Checkbox mt={8} checked={t.on} onChange={(e) => set({ ...t, on: e.currentTarget.checked })} />
									<Text w={24} mt={6} size='sm' c='dimmed' ta='right'>
										{t.number}
									</Text>
									<Stack gap={4} flex={1} miw={0}>
										<TextInput
											size='sm'
											value={t.title.value}
											disabled={!t.on}
											onChange={(e) => set({ ...t, title: { ...t.title, value: e.target.value } })}
											rightSectionWidth={70}
											rightSection={
												<LatinToggle
													names={[t.title.name]}
													latin={t.title.latin}
													onChange={(on) => set({ ...t, title: picked(t.title.name, on) })}
												/>
											}
										/>
										<Group gap='xs' wrap='nowrap'>
											<TagsInput
												splitChars={[]}
												size='xs'
												flex={1}
												placeholder='Artists'
												disabled={!t.on}
												value={t.artists.value}
												onChange={(value) => set({ ...t, artists: { ...t.artists, value } })}
											/>
											<LatinToggle
												names={t.artists.names}
												latin={t.artists.latin}
												onChange={(on) => set({ ...t, artists: pickedList(t.artists.names, on) })}
											/>
										</Group>
									</Stack>
									<Text mt={6} size='sm' c='dimmed'>
										{length(t.seconds)}
									</Text>
								</Group>
							);
						})}
					</Stack>
					<Group justify='flex-end'>
						<Button leftSection={<TbDisc />} disabled={!chosen || !form.title.value.trim()} onClick={start}>
							Import {chosen} {chosen === 1 ? 'Song' : 'Songs'}
						</Button>
					</Group>
				</>
			)}
		</Stack>
	);
};
