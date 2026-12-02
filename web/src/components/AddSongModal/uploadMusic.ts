import { FileWithPath } from '@mantine/dropzone';
import { apiSend, apiUrl } from '../../api';
import { NewUpload } from '../../types/NewUpload';
import { UploadSession } from '../../types/UploadSession';
import { UploadFile } from '../../types/UploadFile';
import { CommitTrack } from '../../types/CommitTrack';
import { AlbumCoverChoice } from '../../types/AlbumCoverChoice';

const PARALLEL_UPLOADS = 3;

export const cleanYouTubeUrl = (urlString: string): string => {
	try {
		const normalized = /^https?:\/\//i.test(urlString) ? urlString : `https://${urlString}`;
		const url = new URL(normalized);

		let videoId = url.searchParams.get('v');
		if (!videoId && url.hostname.endsWith('youtu.be')) {
			videoId = url.pathname.slice(1); // youtu.be/<id>
		}
		if (!videoId) return '';

		return `https://www.youtube.com/watch?v=${videoId}`;
	} catch (error) {
		console.error('yt url parse error:', error);
		return '';
	}
};

// Only in secure contexts, the server checks after upload anyway
const sha256 = async (file: File): Promise<string | undefined> => {
	if (!crypto.subtle) return undefined;
	const hash = await crypto.subtle.digest('SHA-256', await file.arrayBuffer());
	return Array.from(new Uint8Array(hash), (b) => b.toString(16).padStart(2, '0')).join('');
};

/** Stages files and yt urls, calling onUpdate as files finish */
export const handleUpload = async (
	files: FileWithPath[],
	ytUrls: string[],
	onUpdate: (session: UploadSession) => void,
): Promise<UploadSession> => {
	const body: NewUpload = {
		files: await Promise.all(
			files.map(async (file) => ({
				name: file.name,
				size: file.size,
				mimeType: file.type,
				sha256: await sha256(file),
			})),
		),
		ytUrls,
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
	const worker = async () => {
		for (let next = queue.shift(); next; next = queue.shift()) {
			setFile({ ...next.file, status: 'uploading' });
			try {
				const res = await fetch(apiUrl(`/uploads/${session.id}/files/${next.file.id}`), {
					method: 'PUT',
					credentials: 'include',
					body: next.data,
				});
				setFile(res.ok ? await res.json() : { ...next.file, status: 'error', error: await res.text() });
			} catch (e) {
				setFile({ ...next.file, status: 'error', error: String(e) });
			}
		}
	};
	await Promise.all(Array.from({ length: PARALLEL_UPLOADS }, worker));

	// yt downloads finish on the server
	while (session.files.some((f) => f.status === 'downloading')) {
		await new Promise((resolve) => setTimeout(resolve, 1000));
		session = await apiSend<UploadSession>(`/uploads/${session.id}`, 'GET');
		onUpdate(session);
	}
	return session;
};

export const commitUpload = (sessionId: number, tracks: CommitTrack[], albumCovers: AlbumCoverChoice[]) =>
	apiSend<number[]>(`/uploads/${sessionId}/commit`, 'POST', { tracks, albumCovers });

export const discardUpload = (sessionId: number) => apiSend(`/uploads/${sessionId}`, 'DELETE');

export const splitNames = (names: string) =>
	names
		.split(',')
		.map((name) => name.trim())
		.filter(Boolean);
