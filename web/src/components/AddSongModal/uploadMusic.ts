import { FileWithPath } from '@mantine/dropzone';
import useSWR from 'swr';
import { apiFetcher, apiSend, apiUrl } from '../../api';
import { NewUpload } from '../../types/NewUpload';
import { UploadSession } from '../../types/UploadSession';
import { UploadFile } from '../../types/UploadFile';
import { CommitTrack } from '../../types/CommitTrack';
import { AlbumCoverChoice } from '../../types/AlbumCoverChoice';
import { CommitProgress } from '../../types/CommitProgress';
import { CommitStatus } from '../../types/CommitStatus';

const PARALLEL_UPLOADS = 4;
const COMMIT_POLL_MS = 500;

export type YouTubeLink = { video?: string; playlist?: string };

/** The video and playlist a link points to, without the extras. Neither if it isn't YouTube */
export const parseYouTubeUrl = (urlString: string): YouTubeLink => {
	try {
		const normalized = /^https?:\/\//i.test(urlString) ? urlString : `https://${urlString}`;
		const url = new URL(normalized);
		if (!/(^|\.)(youtube\.com|youtu\.be)$/.test(url.hostname)) return {};
		const host = url.hostname === 'music.youtube.com' ? url.hostname : 'www.youtube.com';
		if (url.pathname.startsWith('/browse/')) return { playlist: `https://${host}${url.pathname}` };

		// Mixes (RD...) are endless radio queues, not playlists
		const list = url.searchParams.get('list');
		const playlist = list && !list.startsWith('RD') ? `https://${host}/playlist?list=${list}` : undefined;
		const videoId =
			url.searchParams.get('v') || (url.hostname.endsWith('youtu.be') ? url.pathname.slice(1) : null);
		const video = videoId ? `https://www.youtube.com/watch?v=${videoId}` : undefined;
		return { video, playlist };
	} catch (error) {
		console.error('yt url parse error:', error);
		return {};
	}
};

// Only in secure contexts, the server checks after upload anyway
const sha256 = async (file: File): Promise<string | undefined> => {
	if (!crypto.subtle) return undefined;
	const hash = await crypto.subtle.digest('SHA-256', await file.arrayBuffer());
	return Array.from(new Uint8Array(hash), (b) => b.toString(16).padStart(2, '0')).join('');
};

export type UploadProgress = {
	stage: 'hashing' | 'uploading';
	loaded: number;
	total: number;
	/** Bytes sent per file id */
	files: Record<number, number>;
};

/** fetch can't report upload progress */
const putFile = (url: string, body: File, onProgress: (loaded: number) => void) =>
	new Promise<{ ok: boolean; status: number; text: string }>((resolve, reject) => {
		const xhr = new XMLHttpRequest();
		xhr.open('PUT', url);
		xhr.withCredentials = true;
		xhr.upload.onprogress = (e) => onProgress(e.loaded);
		xhr.onload = () =>
			resolve({ ok: xhr.status >= 200 && xhr.status < 300, status: xhr.status, text: xhr.responseText });
		xhr.onerror = () => reject(new Error('network error'));
		xhr.send(body);
	});

/** Stages files and yt urls, calling onUpdate as files finish */
export const handleUpload = async (
	files: FileWithPath[],
	ytUrls: string[],
	/** Downloaded by the server, songs or zips of them */
	urls: string[],
	onUpdate: (session: UploadSession) => void,
	onProgress: (progress: UploadProgress) => void = () => {},
): Promise<UploadSession> => {
	// One at a time so a big album isn't all in memory at once
	const total = files.reduce((sum, file) => sum + file.size, 0);
	const hashes: (string | undefined)[] = [];
	for (const file of files) {
		hashes.push(await sha256(file));
		onProgress({ stage: 'hashing', loaded: hashes.reduce((sum, _, i) => sum + files[i].size, 0), total, files: {} });
	}
	const body: NewUpload = {
		files: files.map((file, i) => ({
			name: file.name,
			size: file.size,
			mimeType: file.type,
			sha256: hashes[i],
		})),
		ytUrls,
		urls,
	};
	let session = await apiSend<UploadSession>('/uploads', 'POST', body);
	onUpdate(session);

	const setFile = (file: UploadFile) => {
		session = { ...session, files: session.files.map((f) => (f.id === file.id ? file : f)) };
		onUpdate(session);
	};

	// Files are created in the order sent, yt ones after
	const queue = session.files
		.slice(0, files.length)
		.map((file, i) => ({ file, data: files[i] }))
		.filter(({ file }) => file.status === 'waiting');
	const sent: Record<number, number> = {};
	const uploadTotal = queue.reduce((sum, { data }) => sum + data.size, 0);
	const report = () =>
		onProgress({
			stage: 'uploading',
			loaded: Object.values(sent).reduce((sum, n) => sum + n, 0),
			total: uploadTotal,
			files: { ...sent },
		});
	report();
	const worker = async () => {
		for (let next = queue.shift(); next; next = queue.shift()) {
			const { file, data } = next;
			setFile({ ...file, status: 'uploading' });
			try {
				const res = await putFile(apiUrl(`/uploads/${session.id}/files/${file.id}`), data, (loaded) => {
					sent[file.id] = loaded;
					report();
				});
				setFile(res.ok ? JSON.parse(res.text) : { ...file, status: 'error', error: res.text });
			} catch (e) {
				setFile({ ...file, status: 'error', error: String(e) });
			}
			sent[file.id] = data.size;
			report();
		}
	};
	await Promise.all(Array.from({ length: PARALLEL_UPLOADS }, worker));

	// Link downloads finish on the server
	return waitForDownloads(session, onUpdate);
};

/** Still coming from a link or out of a zip */
export const isBusy = (file: UploadFile) => file.status === 'downloading' || file.status === 'unpacking';

/** Polls until the server has every linked file */
export const waitForDownloads = async (
	session: UploadSession,
	onUpdate: (session: UploadSession) => void,
): Promise<UploadSession> => {
	while (session.files.some(isBusy)) {
		await new Promise((resolve) => setTimeout(resolve, 1000));
		session = await apiSend<UploadSession>(`/uploads/${session.id}`, 'GET');
		onUpdate(session);
	}
	return session;
};

/** Uploads on the server not added yet, polled while any are downloading */
export const useUploads = (enabled: boolean) =>
	useSWR<UploadSession[]>(enabled ? '/uploads' : null, apiFetcher, {
		refreshInterval: (sessions) => (sessions?.some((s) => s.files.some(isBusy)) ? 1500 : 0),
	});

export const isCommitting = (progress: CommitProgress) => !progress.trackIds && !progress.error;

/** Uploads being added, and ones finished lately. Polled while any are running */
export const useCommits = (enabled: boolean) =>
	useSWR<CommitStatus[]>(enabled ? '/uploads/commits' : null, apiFetcher, {
		refreshInterval: (commits) => (commits?.some((c) => isCommitting(c.progress)) ? 1500 : 0),
	});

/** Uploads the open Add Songs dialog is showing, so they don't also notify */
export const watching = new Set<number>();
/** Closed while being added, so finishing notifies */
export const leftAdding = new Set<number>();

const formatBytes = (bytes: number) =>
	bytes >= 1e9 ? `${(bytes / 1e9).toFixed(1)} GB` : `${Math.round(bytes / 1e6)} MB`;

/** "downloading 1.2 GB / 6.0 GB", "unpacking 40%" */
export const progressText = (file: UploadFile) => {
	const { done = 0, total = null } = file.progress ?? {};
	if (file.status === 'unpacking') return total ? `unpacking ${Math.floor((done / total) * 100)}%` : 'unpacking';
	return total ? `downloading ${formatBytes(done)} / ${formatBytes(total)}` : `downloading ${formatBytes(done)}`;
};

/** How far along a session's downloads are, as a percent if it's known */
export const sessionProgress = (session: UploadSession) => {
	const busy = session.files.filter(isBusy);
	const current = busy[0];
	if (!current) return null;
	const done = busy.reduce((sum, f) => sum + (f.progress?.done ?? 0), 0);
	const total = busy.every((f) => f.progress?.total != null)
		? busy.reduce((sum, f) => sum + f.progress!.total!, 0)
		: null;
	return {
		label: busy.length > 1 ? `${progressText(current)}, ${busy.length - 1} more` : progressText(current),
		percent: total ? (done / total) * 100 : null,
	};
};

/** "saving 3 / 12 songs, 40 MB / 300 MB" */
export const commitText = (p: CommitProgress) =>
	`saving ${p.filesDone} / ${p.filesTotal} songs, ${formatBytes(p.bytesDone)} / ${formatBytes(p.bytesTotal)}`;

export const commitPercent = (p: CommitProgress) => (p.bytesTotal ? (p.bytesDone / p.bytesTotal) * 100 : 0);

/** An album name from its songs, else a file's */
export const uploadTitle = (session: UploadSession) => {
	const album = session.files.find((f) => f.meta?.album)?.meta?.album;
	if (album) return album;
	const [first, ...rest] = session.files;
	if (!first) return 'Upload';
	return rest.length ? `${first.name} and ${rest.length} more` : first.name;
};

/** Commit runs on the server, this polls it until it's done */
export const commitUpload = async (
	sessionId: number,
	tracks: CommitTrack[],
	albumCovers: AlbumCoverChoice[],
	onProgress: (progress: CommitProgress) => void = () => {},
): Promise<number[]> => {
	let progress = await apiSend<CommitProgress>(`/uploads/${sessionId}/commit`, 'POST', { tracks, albumCovers });
	onProgress(progress);
	while (!progress.trackIds && !progress.error) {
		await new Promise((resolve) => setTimeout(resolve, COMMIT_POLL_MS));
		progress = await apiSend<CommitProgress>(`/uploads/${sessionId}/commit`, 'GET');
		onProgress(progress);
	}
	if (progress.error) throw new Error(progress.error);
	return progress.trackIds!;
};

export const discardUpload = (sessionId: number) => apiSend(`/uploads/${sessionId}`, 'DELETE');

export const splitNames = (names: string) =>
	names
		.split(',')
		.map((name) => name.trim())
		.filter(Boolean);
