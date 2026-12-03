import {
	Button,
	Center,
	Checkbox,
	Group,
	Image,
	List,
	Loader,
	NumberInput,
	Progress,
	SegmentedControl,
	Select,
	Stack,
	Stepper,
	Text,
	Textarea,
	TextInput,
} from '@mantine/core';
import { TbUpload, TbX, TbMusic } from 'react-icons/tb';
import {
	Dropzone as MantineDropzone,
	DropzoneProps,
	FileWithPath,
} from '@mantine/dropzone';
import { useAuth } from '../../utils/useAuth';
import { Dispatch, SetStateAction, useEffect, useRef, useState } from 'react';
import {
	parseYouTubeUrl,
	commitPercent,
	commitText,
	commitUpload,
	discardUpload,
	isCommitting,
	leftAdding,
	handleUpload,
	isBusy,
	progressText,
	sessionProgress,
	splitNames,
	uploadTitle,
	useCommits,
	useUploads,
	waitForDownloads,
	watching,
	UploadProgress,
} from './uploadMusic';
import { CommitProgress } from '../../types/CommitProgress';
import { TagNamesInput } from '../TagInputs';
import { mutate } from 'swr';
import { closeAllModals } from '@mantine/modals';
import { apiUrl } from '../../api';
import { resolveTags } from '../../utils/tags';
import { useLibrary } from '../../utils/maps';
import { UploadSession } from '../../types/UploadSession';
import { UploadFile } from '../../types/UploadFile';
import { isZip, unzipMusic } from './unzip';

const ACCEPTED_MIME_TYPES = [
	'audio/*',
	'image/jpeg',
	'image/png',
	'image/webp',
	'application/zip',
	'application/x-zip-compressed',
];

/** Editable copy of a staged file's tags, names are comma separated */
type Draft = {
	fileId: number;
	/** Album as read from the file, groups tracks while editing */
	group: string;
	include: boolean;
	title: string;
	artists: string;
	trackNo: number | null;
	discNo: number | null;
	album: string;
	albumArtists: string;
	year: number | null;
	hasCover: boolean;
};

const toDraft = (file: UploadFile): Draft => {
	const meta = file.meta!;
	return {
		fileId: file.id,
		group: meta.album ?? '',
		include: true,
		title: meta.title,
		artists: meta.artists.join(', '),
		trackNo: meta.trackNo,
		discNo: meta.discNo,
		album: meta.album ?? '',
		albumArtists: meta.albumArtists.join(', '),
		year: meta.year,
		hasCover: meta.hasCover,
	};
};

const formatMb = (bytes: number) => `${(bytes / 1e6).toFixed(0)}`;

const ProgressBar = ({ label, value }: { label: string; value: number }) => (
	<Stack gap={4} w='100%'>
		<Text size='sm' c='dimmed'>
			{label}
		</Text>
		<Progress value={value} transitionDuration={200} />
	</Stack>
);

const statusText = (file: UploadFile, sent?: number) => {
	switch (file.status) {
		case 'uploading':
			return sent != null && file.meta === null ? `uploading ${sent}%` : 'uploading';
		case 'downloading':
		case 'unpacking':
			return progressText(file);
		case 'duplicate':
			return 'already in library';
		case 'error':
			return `error: ${file.error}`;
		default:
			return file.status;
	}
};

/** `resumeId` opens an upload already on the server, e.g. from a notification */
export const AddSongModal = ({ resumeId }: { resumeId?: number }) => {
	const { user } = useAuth({ admin: true });
	const { data: uploads, mutate: refreshUploads } = useUploads(!!user?.admin);
	const { data: commits } = useCommits(!!user?.admin);
	/** Closed, so a commit finishing doesn't close other dialogs */
	const open = useRef(true);
	const committing = useRef(false);
	useEffect(() => {
		open.current = true;
		return () => {
			open.current = false;
		};
	}, []);
	const [files, setFiles] = useState<FileWithPath[]>([]);
	const [ytUrl, setYtUrl] = useState<string>('');
	// Links with a video and a playlist that should be just the video
	const [justVideo, setJustVideo] = useState<Set<string>>(new Set());
	const links = ytUrl
		.split('\n')
		.map((line) => line.trim())
		.filter(Boolean)
		.map((text) => ({ text, ...parseYouTubeUrl(text) }));
	const [session, setSession] = useState<UploadSession | null>(null);
	const [drafts, setDrafts] = useState<Draft[]>([]);
	/** Album group -> image file id, unset uses the songs' art */
	const [covers, setCovers] = useState<Record<string, number | null>>({});
	/** Album group -> tag names for all its songs */
	const [groupTags, setGroupTags] = useState<Record<string, string[]>>({});
	const { library } = useLibrary();
	const [loading, setLoading] = useState(false);
	const [active, setActive] = useState(0);
	const [error, setError] = useState('');
	const [uploadProgress, setUploadProgress] = useState<UploadProgress | null>(null);
	const [commitProgress, setCommitProgress] = useState<CommitProgress | null>(null);
	const resumed = useRef(false);
	/** Discarded while it was downloading, so the wait ending isn't an error */
	const discarded = useRef<number | null>(null);

	// Shown here, so no notification for it. Closing leaves it to notify
	const sessionId = session?.id;
	useEffect(() => {
		if (sessionId == null) return;
		watching.add(sessionId);
		return () => {
			watching.delete(sessionId);
			if (committing.current) leftAdding.add(sessionId);
			refreshUploads();
			mutate('/uploads/commits');
		};
	}, [sessionId]);

	useEffect(() => {
		const found = uploads?.find((u) => u.id === resumeId);
		if (resumed.current || !found) return;
		resumed.current = true;
		resume(found);
	}, [uploads]);

	if (!user) {
		return (
			<Center>
				<Loader size='xl' />
			</Center>
		);
	}

	const upload = async () => {
		const youTube = links.filter((link) => link.video || link.playlist);
		const direct = links.filter((link) => !link.video && !link.playlist);
		const bad = direct.find((link) => !/^https?:\/\/\S+$/i.test(link.text));
		if (bad) {
			setError(`Not a link: ${bad.text}`);
			return;
		}
		const ytUrls = youTube.map((link) =>
			link.video && (!link.playlist || justVideo.has(link.text)) ? link.video : link.playlist!,
		);
		const urls = direct.map((link) => link.text);
		discarded.current = null;
		setError('');
		setLoading(true);
		try {
			const done = await handleUpload(files, ytUrls, urls, (s) => {
				setSession(s);
				refreshUploads();
			}, setUploadProgress);
			await review(done);
		} catch (e) {
			if (discarded.current != null) return;
			console.error(e);
			setError(e instanceof Error ? e.message : String(e));
		} finally {
			setLoading(false);
			setUploadProgress(null);
		}
	};

	/** On to editing once everything's on the server */
	const review = async (done: UploadSession) => {
		const ready = done.files.filter((f) => f.status === 'ready' && f.meta);
		const images = done.files.filter((f) => f.status === 'ready' && f.isImage);
		if (!ready.length) {
			setError('Nothing to add');
			await discardUpload(done.id);
			setSession(null);
			return;
		}
		const drafts = ready.map(toDraft);
		setDrafts(drafts);
		// One image for one album is surely its cover
		const groups = [...new Set(drafts.map((d) => d.group))];
		setCovers(groups.length === 1 && images.length === 1 ? { [groups[0]]: images[0].id } : {});
		setActive(1);
	};

	/** Picks up an upload left running in the background */
	const resume = async (upload: UploadSession) => {
		discarded.current = null;
		setError('');
		setSession(upload);
		setLoading(true);
		try {
			await review(await waitForDownloads(upload, setSession));
			if (upload.commitError) setError(`Last try failed: ${upload.commitError}`);
		} catch (e) {
			if (discarded.current != null) return;
			console.error(e);
			setError(e instanceof Error ? e.message : String(e));
		} finally {
			setLoading(false);
		}
	};

	const discard = async (upload: UploadSession) => {
		await discardUpload(upload.id).catch(console.error);
		refreshUploads();
	};

	const submit = async () => {
		if (!session) return;
		const included = drafts.filter((d) => d.include);
		if (included.some((d) => !d.title.trim())) {
			setError('Every track needs a title');
			return;
		}
		setError('');
		setLoading(true);
		committing.current = true;
		try {
			const tagIds = await resolveTags(
				included.flatMap((d) => groupTags[d.group] ?? []),
				library?.tagsArray ?? [],
			);
			await commitUpload(
				session.id,
				included.map((d) => ({
					fileId: d.fileId,
					title: d.title,
					album: d.album.trim() || null,
					albumArtists: splitNames(d.albumArtists),
					artists: splitNames(d.artists),
					trackNo: d.trackNo,
					discNo: d.discNo,
					year: d.year,
					tagIds: (groupTags[d.group] ?? []).map((name) => tagIds.get(name.toLowerCase())!),
				})),
				[...new Set(included.map((d) => d.group))].flatMap((group) => {
					const fileId = covers[group];
					const album = drafts.find((d) => d.group === group)?.album.trim();
					return fileId != null && album ? [{ album, fileId }] : [];
				}),
				setCommitProgress,
			);
			mutate('/library');
			mutate('/assets');
			if (open.current) closeAllModals();
		} catch (e) {
			console.error(e);
			setError(e instanceof Error ? e.message : String(e));
		} finally {
			committing.current = false;
			setLoading(false);
			setCommitProgress(null);
		}
	};

	const cancel = async () => {
		if (session) {
			discarded.current = session.id;
			await discardUpload(session.id).catch(console.error);
			refreshUploads();
		}
		setSession(null);
		setLoading(false);
		setDrafts([]);
		setGroupTags({});
		setActive(0);
	};

	const editDraft = (fileId: number, change: Partial<Draft>) =>
		setDrafts((prev) => prev.map((d) => (d.fileId === fileId ? { ...d, ...change } : d)));
	const editGroup = (group: string, change: Partial<Draft>) =>
		setDrafts((prev) => prev.map((d) => (d.group === group ? { ...d, ...change } : d)));

	const adding = commits?.filter((c) => isCommitting(c.progress)) ?? [];
	const groups = [...new Set(drafts.map((d) => d.group))];
	const images = session?.files.filter((f) => f.status === 'ready' && f.isImage) ?? [];
	const skipped = session?.files.filter((f) => f.status === 'duplicate' || f.status === 'error') ?? [];

	return (
		<Stepper active={active} onStepClick={() => { }}>
			<Stepper.Step label='Upload Files'>
				<Stack align='center'>
					{!session && !!(uploads?.length || adding.length) && (
						<Stack gap='xs' w='100%'>
							<Text fw={600}>Unfinished uploads</Text>
							{adding.map(({ sessionId, title, progress }) => (
								<Stack key={sessionId} gap={4}>
									<Text size='sm' truncate>
										{title}
									</Text>
									<Text size='xs' c='dimmed'>
										{commitText(progress)}
									</Text>
									<Progress size='sm' value={commitPercent(progress)} />
								</Stack>
							))}
							{uploads?.map((upload) => {
								const progress = sessionProgress(upload);
								return (
									<Group key={upload.id} wrap='nowrap'>
										<Stack gap={4} flex={1} miw={0}>
											<Text size='sm' truncate>
												{uploadTitle(upload)}
											</Text>
											{progress ? (
												<>
													<Text size='xs' c='dimmed'>
														{progress.label}
													</Text>
													<Progress size='sm' value={progress.percent ?? 100} animated={progress.percent == null} />
												</>
											) : upload.commitError ? (
												<Text size='xs' c='red'>
													Couldn't add: {upload.commitError}
												</Text>
											) : (
												<Text size='xs' c='dimmed'>
													{upload.files.filter((f) => f.status === 'ready').length} ready to add
												</Text>
											)}
										</Stack>
										<Button size='xs' onClick={() => resume(upload)}>
											Review
										</Button>
										<Button size='xs' variant='light' color='gray' onClick={() => discard(upload)}>
											Discard
										</Button>
									</Group>
								);
							})}
						</Stack>
					)}
					<Dropzone loading={loading} setFiles={setFiles} />
					{!!files.length && (
						<List>
							{files.map(({ name }, i) => {
								const file = session?.files[i];
								const sent = file && uploadProgress?.files[file.id];
								const percent = file && sent != null ? Math.floor((sent / files[i].size) * 100) : undefined;
								return (
									<List.Item key={name + i}>
										{name}
										{file && <Text span c='dimmed'> - {statusText(file, percent)}</Text>}
									</List.Item>
								);
							})}
						</List>
					)}
					<Textarea
						w='100%'
						label='Links'
						description='One per line. YouTube videos or playlists, a playlist becomes an album. Other links are downloaded by the server, a song or a zip of them'
						autosize
						minRows={1}
						value={ytUrl}
						disabled={loading}
						onChange={(e) => setYtUrl(e.target.value)}
					/>
					{links
						.filter((link) => link.video && link.playlist)
						.map((link) => (
							<Group key={link.text} w='100%' justify='space-between' wrap='nowrap'>
								<Text size='sm' truncate>
									{link.text}
								</Text>
								<SegmentedControl
									size='xs'
									disabled={loading}
									data={[
										{ value: 'playlist', label: 'Whole playlist' },
										{ value: 'video', label: 'Just this video' },
									]}
									value={justVideo.has(link.text) ? 'video' : 'playlist'}
									onChange={(v) =>
										setJustVideo((prev) => {
											const next = new Set(prev);
											if (v === 'video') next.add(link.text);
											else next.delete(link.text);
											return next;
										})
									}
								/>
							</Group>
						))}
					{session && session.files.slice(files.length).some((f) => isBusy(f) || f.status === 'error') && (
						<Stack gap={6} w='100%'>
							{session.files.slice(files.length).map((file) => (
								<div key={file.id}>
									<Text size='sm' truncate title={file.name}>
										{file.name}
									</Text>
									<Text size='xs' c={file.status === 'error' ? 'red' : 'dimmed'} style={{ overflowWrap: 'anywhere' }}>
										{statusText(file)}
									</Text>
								</div>
							))}
						</Stack>
					)}
					{session && sessionProgress(session) && (
						<Group gap='xs'>
							<Text size='sm' c='dimmed'>
								This keeps going on the server if you close this
							</Text>
							<Button size='xs' variant='light' color='gray' onClick={cancel}>
								Cancel
							</Button>
						</Group>
					)}
					{!!uploadProgress?.total && (
						<ProgressBar
							label={
								uploadProgress.stage === 'hashing'
									? 'Checking files'
									: `Uploading ${formatMb(uploadProgress.loaded)} / ${formatMb(uploadProgress.total)} MB`
							}
							value={uploadProgress.total ? (uploadProgress.loaded / uploadProgress.total) * 100 : 0}
						/>
					)}
					{error && (
						<Text c='red' style={{ overflowWrap: 'anywhere' }}>
							{error}
						</Text>
					)}
					<Button disabled={!files.length && !ytUrl.trim()} loading={loading} onClick={upload}>
						Begin Upload
					</Button>
				</Stack>
			</Stepper.Step>
			<Stepper.Step label='Edit Metadata'>
				<Stack align='stretch'>
					{groups.map((group) => {
						const tracks = drafts.filter((d) => d.group === group);
						const first = tracks[0];
						const trackCover = tracks.find((d) => d.hasCover);
						const coverFileId = covers[group] ?? trackCover?.fileId;
						return (
							<Stack key={group} gap='xs'>
								<Group align='end' wrap='nowrap'>
									{coverFileId != null && session && (
										<Image
											w={56}
											h={56}
											radius='sm'
											src={apiUrl(`/uploads/${session.id}/files/${coverFileId}/cover`)}
										/>
									)}
									<TextInput
										flex={1}
										label='Album'
										value={first.album}
										onChange={(e) => editGroup(group, { album: e.target.value })}
									/>
									<TextInput
										flex={1}
										label='Album Artists'
										value={first.albumArtists}
										onChange={(e) => editGroup(group, { albumArtists: e.target.value })}
									/>
									{!!images.length && (
										<Select
											label='Cover'
											placeholder="From songs"
											clearable
											data={images.map((f) => ({ value: String(f.id), label: f.name }))}
											value={covers[group] != null ? String(covers[group]) : null}
											onChange={(v) => setCovers((prev) => ({ ...prev, [group]: v ? Number(v) : null }))}
										/>
									)}
								</Group>
								<TagNamesInput
									placeholder='Tags for every song'
									value={groupTags[group] ?? []}
									onChange={(names) => setGroupTags((prev) => ({ ...prev, [group]: names }))}
								/>
								{tracks.map((d) => (
									<Group key={d.fileId} wrap='nowrap' gap='xs'>
										<Checkbox
											checked={d.include}
											onChange={(e) => editDraft(d.fileId, { include: e.target.checked })}
										/>
										<NumberInput
											w={60}
											placeholder='#'
											min={1}
											hideControls
											value={d.trackNo ?? ''}
											onChange={(v) => editDraft(d.fileId, { trackNo: typeof v === 'number' ? v : null })}
										/>
										<TextInput
											flex={2}
											placeholder='Title'
											value={d.title}
											onChange={(e) => editDraft(d.fileId, { title: e.target.value })}
										/>
										<TextInput
											flex={1}
											placeholder='Artists'
											value={d.artists}
											onChange={(e) => editDraft(d.fileId, { artists: e.target.value })}
										/>
									</Group>
								))}
							</Stack>
						);
					})}
					{!!skipped.length && (
						<List size='sm' c='dimmed'>
							{skipped.map((f) => (
								<List.Item key={f.id}>
									{f.name} - {statusText(f)}
								</List.Item>
							))}
						</List>
					)}
					{commitProgress && (
						<ProgressBar
							label={`Saving ${commitProgress.filesDone} / ${commitProgress.filesTotal} songs · ${formatMb(commitProgress.bytesDone)} / ${formatMb(commitProgress.bytesTotal)} MB`}
							value={commitProgress.bytesTotal ? (commitProgress.bytesDone / commitProgress.bytesTotal) * 100 : 0}
						/>
					)}
					{commitProgress && (
						<Text size='sm' c='dimmed'>
							This keeps going on the server if you close this
						</Text>
					)}
					{error && <Text c='red'>{error}</Text>}
					<Group justify='center'>
						<Button variant='light' color='gray' disabled={loading} onClick={cancel}>
							Cancel
						</Button>
						<Button loading={loading} onClick={submit}>
							Add {drafts.filter((d) => d.include).length} Songs
						</Button>
					</Group>
				</Stack>
			</Stepper.Step>
			<Stepper.Completed>Completed!</Stepper.Completed>
		</Stepper>
	);
};

export function Dropzone({
	setFiles,
	loading,
	...props
}: Partial<DropzoneProps> & {
	setFiles: Dispatch<SetStateAction<FileWithPath[]>>;
}) {
	const [unzipping, setUnzipping] = useState(false);
	const [unzipError, setUnzipError] = useState<string | null>(null);

	const onDrop = async (dropped: FileWithPath[]) => {
		setFiles((prev) => [...prev, ...dropped.filter((f) => !isZip(f))]);
		const zips = dropped.filter(isZip);
		if (!zips.length) return;
		setUnzipping(true);
		setUnzipError(null);
		for (const zip of zips) {
			try {
				const inner = await unzipMusic(zip);
				setFiles((prev) => [...prev, ...inner]);
			} catch (err) {
				console.error(err);
				setUnzipError(`Couldn't unzip ${zip.name}`);
			}
		}
		setUnzipping(false);
	};

	return (
		<>
		<MantineDropzone
			onDrop={onDrop}
			onReject={(files) => console.log('rejected files', files)}
			accept={ACCEPTED_MIME_TYPES}
			loading={loading || unzipping}
			{...props}
		>
			<Group
				justify='center'
				gap='xl'
				mih={220}
				style={{ pointerEvents: 'none' }}
			>
				<MantineDropzone.Accept>
					<TbUpload size={52} color='var(--mantine-color-blue-6)' />
				</MantineDropzone.Accept>
				<MantineDropzone.Reject>
					<TbX size={52} color='var(--mantine-color-red-6)' />
				</MantineDropzone.Reject>
				<MantineDropzone.Idle>
					<TbMusic size={52} color='var(--mantine-color-dimmed)' />
				</MantineDropzone.Idle>

				<div>
					<Text size='xl' inline>
						Drag music here or click to select files
					</Text>
					<Text size='sm' c='dimmed' inline mt={7}>
						Attach as many files as you like, whole albums and their cover images too, or zips of them
					</Text>
				</div>
			</Group>
		</MantineDropzone>
		{unzipError && (
			<Text size='sm' c='red'>
				{unzipError}
			</Text>
		)}
		</>
	);
}
