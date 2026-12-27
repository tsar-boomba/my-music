import { useEffect, useRef, useState } from 'react';
import { FileWithPath } from '@mantine/dropzone';
import { mutate } from 'swr';
import { closeAllModals } from '@mantine/modals';
import {
	parseYouTubeUrl,
	commitUpload,
	discardUpload,
	handleUpload,
	useUploads,
	waitForDownloads,
	watching,
	followed,
	UploadProgress,
} from './uploadMusic';
import { CommitProgress } from '../../types/CommitProgress';
import { resolveTags } from '../../utils/tags';
import { useLibrary } from '../../utils/maps';
import { UploadSession } from '../../types/UploadSession';
import { UploadFile } from '../../types/UploadFile';

/** Editable copy of a staged file's tags */
type Draft = {
	fileId: number;
	/** Album as read from the file, groups tracks while editing */
	group: string;
	include: boolean;
	title: string;
	artists: string[];
	trackNo: number | null;
	discNo: number | null;
	album: string;
	albumArtists: string[];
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
		artists: meta.artists,
		trackNo: meta.trackNo,
		discNo: meta.discNo,
		album: meta.album ?? '',
		albumArtists: meta.albumArtists,
		year: meta.year,
		hasCover: meta.hasCover,
	};
};

/** Everything the Add Songs dialog's steps share. `resumeId` opens an upload
 * already on the server, e.g. from a notification */
export const useAddSongs = (admin: boolean, resumeId?: number) => {
	const { data: uploads, mutate: refreshUploads } = useUploads(admin);
	/** Closed, so a commit finishing doesn't close other dialogs */
	const open = useRef(true);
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
	/** While adding, so closing hands it to the notifications */
	const adding = useRef<CommitProgress | null>(null);
	/** Adding was asked for, the server may not have it yet */
	const submitting = useRef(false);
	const resumed = useRef(false);
	/** Discarded while it was downloading, so the wait ending isn't an error */
	const discarded = useRef<number | null>(null);

	// Shown here, so no notification for it. Closing leaves it to notify
	const sessionId = session?.id;
	useEffect(() => {
		if (sessionId == null) return;
		watching.add(sessionId);
		return () => {
			// Not yet on the server, it's handed over once it is
			if (submitting.current && !adding.current) return;
			watching.delete(sessionId);
			if (adding.current) followed.set(sessionId, adding.current);
			refreshUploads();
		};
	}, [sessionId]);

	useEffect(() => {
		const found = uploads?.find((u) => u.id === resumeId);
		if (resumed.current || !found) return;
		resumed.current = true;
		resume(found);
	}, [uploads]);

	const show = (s: UploadSession) => discarded.current !== s.id && setSession(s);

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
				show(s);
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
		if (!ready.length && done.files.some((f) => f.status === 'waiting')) {
			setError("Its files aren't here yet. They're being sent from another window, or never were");
			setSession(null);
			return;
		}
		// Nothing to review, but the playlist still wants the songs already here
		if (!ready.length && done.files.some((f) => f.playlist && f.status === 'duplicate')) {
			await commitUpload(done.id, [], []);
			mutate('/playlists');
			refreshUploads();
			setSession(null);
			if (open.current) closeAllModals();
			return;
		}
		if (!ready.length) {
			// The list goes with the upload, so say why
			const dupes = done.files.filter((f) => f.status === 'duplicate').length;
			const failed = done.files.find((f) => f.status === 'error');
			setError(
				dupes
					? `Nothing to add, ${dupes === 1 ? "it's" : `all ${dupes} are`} already in your library`
					: failed
						? `Nothing to add, ${failed.name}: ${failed.error}`
						: 'Nothing to add',
			);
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
			await review(await waitForDownloads(upload, show));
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
		submitting.current = true;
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
					albumArtists: d.albumArtists,
					artists: d.artists,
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
				(progress) => {
					if (!adding.current && !open.current) {
						watching.delete(session.id);
						followed.set(session.id, progress);
						refreshUploads();
					}
					adding.current = progress;
					setCommitProgress(progress);
				},
			);
			mutate('/library');
			mutate('/assets');
			mutate('/playlists');
			if (open.current) closeAllModals();
		} catch (e) {
			console.error(e);
			setError(e instanceof Error ? e.message : String(e));
		} finally {
			// Closed before the server had it
			if (!adding.current && !open.current) {
				watching.delete(session.id);
				refreshUploads();
			}
			submitting.current = false;
			adding.current = null;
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


	const groups = [...new Set(drafts.map((d) => d.group))];
	const images = session?.files.filter((f) => f.status === 'ready' && f.isImage) ?? [];
	const playlists = [...new Set(session?.files.flatMap((f) => f.playlist ?? []))];
	const skipped = session?.files.filter((f) => f.status === 'duplicate' || f.status === 'error') ?? [];

	return {
		uploads,
		files,
		setFiles,
		ytUrl,
		setYtUrl,
		justVideo,
		setJustVideo,
		links,
		session,
		drafts,
		groups,
		images,
		skipped,
		playlists,
		covers,
		setCovers,
		groupTags,
		setGroupTags,
		loading,
		active,
		error,
		uploadProgress,
		commitProgress,
		upload,
		resume,
		discard,
		submit,
		cancel,
		editDraft,
		editGroup,
	};
};

export type AddSongs = ReturnType<typeof useAddSongs>;
