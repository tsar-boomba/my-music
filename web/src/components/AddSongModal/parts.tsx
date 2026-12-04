import { Progress, Stack, Text } from '@mantine/core';
import { progressText } from './uploadMusic';
import { UploadFile } from '../../types/UploadFile';

export const formatMb = (bytes: number) => `${(bytes / 1e6).toFixed(0)}`;

export const ProgressBar = ({ label, value }: { label: string; value: number }) => (
	<Stack gap={4} w='100%'>
		<Text size='sm' c='dimmed'>
			{label}
		</Text>
		<Progress value={value} transitionDuration={200} />
	</Stack>
);

export const statusText = (file: UploadFile, sent?: number) => {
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
