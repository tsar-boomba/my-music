import { FileWithPath } from '@mantine/dropzone';
import { unzip } from 'fflate';

const TYPES: Record<string, string> = {
	flac: 'audio/flac',
	mp3: 'audio/mpeg',
	m4a: 'audio/mp4',
	aac: 'audio/aac',
	ogg: 'audio/ogg',
	opus: 'audio/ogg',
	wav: 'audio/wav',
	aiff: 'audio/aiff',
	aif: 'audio/aiff',
	jpg: 'image/jpeg',
	jpeg: 'image/jpeg',
	png: 'image/png',
	webp: 'image/webp',
};

const baseName = (path: string) => path.split('/').pop() ?? path;

/** Mime type for music and covers, skipping folders and macOS junk */
const typeOf = (path: string) => {
	if (path.startsWith('__MACOSX/') || baseName(path).startsWith('.'))
		return undefined;
	return TYPES[path.split('.').pop()?.toLowerCase() ?? ''];
};

export const isZip = (file: File) =>
	/\.zip$/i.test(file.name) || /zip/.test(file.type);

/** The music and images in a zip, like a Bandcamp download */
export const unzipMusic = async (zip: File): Promise<FileWithPath[]> => {
	const data = new Uint8Array(await zip.arrayBuffer());
	const entries = await new Promise<Record<string, Uint8Array>>(
		(resolve, reject) =>
			unzip(
				data,
				{ filter: (f) => typeOf(f.name) !== undefined },
				(err, out) => (err ? reject(err) : resolve(out)),
			),
	);
	return Object.entries(entries)
		.sort(([a], [b]) => a.localeCompare(b, undefined, { numeric: true }))
		.map(([path, bytes]) =>
			Object.assign(
				new File([bytes as BlobPart], baseName(path), { type: typeOf(path) }),
				{
					path,
					relativePath: path,
				},
			),
		);
};
