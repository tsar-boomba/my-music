import { FileWithPath } from '@mantine/dropzone';
import useSWR from 'swr';
import { apiFetcher, apiSend, apiUrl } from '../../api';
import { IN_APP } from '../../inApp';
import { NewUpload } from '../../types/NewUpload';
import { UploadSession } from '../../types/UploadSession';
import { UploadFile } from '../../types/UploadFile';
import { CommitTrack } from '../../types/CommitTrack';
import { AlbumCoverChoice } from '../../types/AlbumCoverChoice';
import { CommitProgress } from '../../types/CommitProgress';

const PARALLEL_UPLOADS = 4;
const COMMIT_POLL_MS = 500;
const PART_BYTES = 4 * 1024 * 1024;

export type YouTubeLink = { video?: string; playlist?: string };

/** The video and playlist a link points to, without the extras. Neither if it's
 * another site. SoundCloud's are all videos here, the server tells them apart */
export const parseYouTubeUrl = (urlString: string): YouTubeLink => {
	try {
		const normalized = /^https?:\/\//i.test(urlString) ? urlString : `https://${urlString}`;
		const url = new URL(normalized);
		if (/(^|\.)soundcloud\.com$/.test(url.hostname)) return { video: normalized };
		if (!/(^|\.)(youtube\.com|youtu\.be)$/.test(url.hostname)) return {};
		const host = url.hostname === 'music.youtube.com' ? url.hostname : 'www.youtube.com';
		if (url.pathname.startsWith('/browse/')) return { playlist: `https://${host}${url.pathname}` };

		// Mixes (RD...) are endless radio queues, not playlists
		const list = url.searchParams.get('list');
		const playlist = list && !list.startsWith('RD') ? `https://${host}/playlist?list=${list}` : undefined;
		const videoId =
			url.searchParams.get('v') ||
			url.pathname.match(/^\/(?:shorts|live)\/([^/]+)/)?.[1] ||
			(url.hostname.endsWith('youtu.be') ? url.pathname.slice(1) : null);
		const video = videoId ? `https://www.youtube.com/watch?v=${videoId}` : undefined;
		return { video, playlist };
	} catch (error) {
		console.error('yt url parse error:', error);
		return {};
	}
};

export type UploadProgress = {
	loaded: number;
	total: number;
	/** Percent sent per file id */
	files: Record<number, number>;
};

/** fetch can't report upload progress */
const putFile = (url: string, body: Blob | ArrayBuffer, onProgress: (loaded: number) => void) =>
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

/** The app's webview reads a whole request before sending any and doesn't say
 * how far it is, so there files go in parts */
const sendFile = async (url: string, file: Blob, onProgress: (loaded: number) => void) => {
	if (!IN_APP) return putFile(url, file, onProgress);
	for (let at = 0; ; at += PART_BYTES) {
		const end = Math.min(at + PART_BYTES, file.size);
		const more = end < file.size;
		const part = await file.slice(at, end).arrayBuffer();
		const res = await putFile(`${url}?offset=${at}&more=${more}`, part, () => {});
		if (!res.ok || !more) return res;
		onProgress(end);
	}
};

/** Uploads this page is still sending files of, the server only sees them waiting */
export const sending = new Set<number>();

/** Stages files, zips of them and links, calling onUpdate as files finish.
 * The server works out what each is */
export const handleUpload = async (
	files: FileWithPath[],
	ytUrls: string[],
	/** Downloaded by the server, songs or zips of them */
	urls: string[],
	onUpdate: (session: UploadSession) => void,
	onProgress: (progress: UploadProgress) => void = () => {},
): Promise<UploadSession> => {
	const body: NewUpload = {
		files: files.map((file) => ({ name: file.name, size: file.size, mimeType: file.type })),
		ytUrls,
		urls,
	};
	let session = await apiSend<UploadSession>('/uploads', 'POST', body);
	onUpdate(session);

	// Each upload answers with the whole session, these are still going
	const uploading = new Set<number>();
	/** Why sending failed, the server only sees them waiting */
	const failed = new Map<number, string>();
	const update = (next: UploadSession) => {
		session = {
			...next,
			files: next.files.map((f) => {
				if (uploading.has(f.id)) return { ...f, status: 'uploading' };
				return failed.has(f.id) ? { ...f, status: 'error', error: failed.get(f.id)! } : f;
			}),
		};
		onUpdate(session);
	};

	// Files are created in the order sent, yt ones after
	const queue = session.files
		.slice(0, files.length)
		.map((file, i) => ({ file, data: files[i] }))
		.filter(({ file }) => file.status === 'waiting');
	const sent: Record<number, number> = {};
	const uploadTotal = queue.reduce((sum, { data }) => sum + data.size, 0);
	const sizes = Object.fromEntries(queue.map(({ file, data }) => [file.id, data.size]));
	const report = () =>
		onProgress({
			loaded: Object.values(sent).reduce((sum, n) => sum + n, 0),
			total: uploadTotal,
			files: Object.fromEntries(
				Object.entries(sent).map(([id, n]) => [id, Math.floor((n / (sizes[+id] || 1)) * 100)]),
			),
		});
	report();
	const worker = async () => {
		for (let next = queue.shift(); next; next = queue.shift()) {
			const { file, data } = next;
			uploading.add(file.id);
			update(session);
			try {
				const res = await sendFile(apiUrl(`/uploads/${session.id}/files/${file.id}`), data, (loaded) => {
					sent[file.id] = loaded;
					report();
				});
				uploading.delete(file.id);
				if (res.ok) update(JSON.parse(res.text));
				else throw new Error(res.text || `Bad response ${res.status}`);
			} catch (e) {
				uploading.delete(file.id);
				failed.set(file.id, e instanceof Error ? e.message : String(e));
				update(session);
			}
			sent[file.id] = data.size;
			report();
		}
	};
	const uploaded = queue.length;
	sending.add(session.id);
	await Promise.all(Array.from({ length: PARALLEL_UPLOADS }, worker));
	sending.delete(session.id);
	// Answers can come back out of order, so the last may be stale
	if (uploaded) update(await apiSend<UploadSession>(`/uploads/${session.id}`, 'GET'));

	// Links and zips finish on the server
	return waitForDownloads(session, onUpdate);
};

/** Still coming from a link or out of a zip */
export const isBusy = (file: UploadFile) => file.status === 'downloading' || file.status === 'unpacking';

/** Polls until the server has every linked file */
export const waitForDownloads = async (
	session: UploadSession,
	onUpdate: (session: UploadSession) => void,
): Promise<UploadSession> => {
	while (sending.has(session.id) || session.files.some(isBusy)) {
		await new Promise((resolve) => setTimeout(resolve, 1000));
		session = await apiSend<UploadSession>(`/uploads/${session.id}`, 'GET');
		onUpdate(session);
	}
	return session;
};

/** Uploads on the server not in the library yet, polled while any are
 * downloading or being added. Added ones leave the list */
export const useUploads = (enabled: boolean) =>
	useSWR<UploadSession[]>(enabled ? '/uploads' : null, apiFetcher, {
		refreshInterval: (sessions) => (sessions?.some((s) => s.adding || s.files.some(isBusy)) ? 1500 : 0),
	});

/** Uploads the open Add Songs dialog is showing, so they don't also notify */
export const watching = new Set<number>();
/** Being added with no dialog showing it, with the last progress seen. Notified
 * about once it's gone from the list, which means it's in the library */
export const followed = new Map<number, CommitProgress>();

export const formatBytes = (bytes: number) =>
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

/** Adding runs on the server, this polls the upload until it's gone, which
 * means it's in the library */
export const commitUpload = async (
	sessionId: number,
	tracks: CommitTrack[],
	albumCovers: AlbumCoverChoice[],
	onProgress: (progress: CommitProgress) => void = () => {},
): Promise<void> => {
	let session = await apiSend<UploadSession>(`/uploads/${sessionId}/commit`, 'POST', { tracks, albumCovers });
	while (session.adding) {
		onProgress(session.adding);
		await new Promise((resolve) => setTimeout(resolve, COMMIT_POLL_MS));
		const res = await fetch(apiUrl(`/uploads/${sessionId}`), { credentials: 'include' }).catch(() => null);
		// Only asking, it's still being added
		if (!res || res.status >= 500) continue;
		if (res.status === 404) return;
		if (!res.ok) throw new Error((await res.text()) || `Bad response ${res.status}`);
		session = await res.json();
	}
	throw new Error(session.commitError ?? 'stopped, try again');
};

export const discardUpload = (sessionId: number) => apiSend(`/uploads/${sessionId}`, 'DELETE');
