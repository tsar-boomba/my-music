import { Rendition } from '../types/Rendition';

export const fileTypeFromMime = (mimeType: string): string => {
	const [, fileType] = mimeType.split('/');
	if (fileType === 'mpeg') return 'mp3';
	if (fileType === 'x-m4a') return 'm4a';
	return fileType;
};

/** "original - flac · 1429 kbps", the codec is left out when it's the format */
export const renditionLabel = (rendition: Rendition) => {
	const format = fileTypeFromMime(rendition.mimeType);
	const codec = rendition.kind === 'original' && rendition.codec !== format ? rendition.codec : null;
	const bitrate = rendition.bitrateKbps != null ? `${rendition.bitrateKbps} kbps` : null;
	return `${rendition.kind} - ${[codec, format, bitrate].filter(Boolean).join(' · ')}`;
};

const CODEC_NAMES: Record<string, string> = {
	opus: 'Opus',
	vorbis: 'Vorbis',
	flac: 'FLAC',
	alac: 'ALAC',
	aac: 'AAC',
	mp3: 'MP3',
};

/** "FLAC · 24-bit · 48 kHz · 1429 kbps", "Opus in MP4 · 48 kHz · 192 kbps" */
export const renditionDetails = (rendition: Rendition) => {
	const codec = rendition.codec ? (CODEC_NAMES[rendition.codec] ?? rendition.codec.toUpperCase()) : null;
	const container = rendition.container ?? fileTypeFromMime(rendition.mimeType);
	const format =
		codec && container.toLowerCase() !== rendition.codec
			? `${codec} in ${container.toUpperCase()}`
			: (codec ?? container.toUpperCase());
	return [
		format,
		rendition.bitDepth != null && `${rendition.bitDepth}-bit`,
		rendition.sampleRate != null && `${rendition.sampleRate / 1000} kHz`,
		rendition.bitrateKbps != null && `${rendition.bitrateKbps} kbps`,
	]
		.filter(Boolean)
		.join(' · ');
};
