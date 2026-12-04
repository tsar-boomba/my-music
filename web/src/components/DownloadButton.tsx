import { Button, Text } from '@mantine/core';
import { modals } from '@mantine/modals';
import { useState } from 'react';
import { TbCircleCheck, TbDownload } from 'react-icons/tb';
import { Pin, downloadSize, formatSize, isPinned, setPinned, useDownloads } from '../utils/downloads';
import { useLibrary } from '../utils/maps';

/** Asks before deleting what's downloaded, it takes a while to get back */
export const confirmRemoveDownload = (name: string, remove: () => Promise<void>) =>
	modals.openConfirmModal({
		title: `Remove ${name} from this device?`,
		centered: true,
		children: (
			<Text size='sm'>
				Its songs are deleted from this device unless something else you've downloaded has them. You can
				download them again later.
			</Text>
		),
		labels: { confirm: 'Remove', cancel: 'Cancel' },
		confirmProps: { color: 'red' },
		onConfirm: () => remove().catch(console.error),
	});

/** Keeps an album or playlist on the device. Only in the app */
export const DownloadButton = ({ pin, name, trackIds }: { pin: Pin; name: string; trackIds: number[] }) => {
	const { status, ids } = useDownloads();
	const { library } = useLibrary();
	const [busy, setBusy] = useState(false);
	if (!status || !trackIds.length) return null;

	const pinned = isPinned(status, pin);
	const wholeLibrary = isPinned(status, { type: 'library' });
	const have = new Set(trackIds.filter((id) => ids.has(id))).size;
	const total = new Set(trackIds).size;
	const on = pinned || wholeLibrary;
	// What it'd take, before downloading
	const tracks = trackIds.flatMap((id) => library?.tracks.get(id) ?? []);
	const size = downloadSize(tracks, status.originals, ids);
	const label = !on
		? `Download${size ? ` · ${formatSize(size)}` : ''}`
		: have < total
			? `Downloading ${have} / ${total}`
			: 'Downloaded';

	const set = async (on: boolean) => {
		setBusy(true);
		await setPinned(pin, on).catch(console.error);
		setBusy(false);
	};
	const toggle = () => (pinned ? confirmRemoveDownload(name, () => set(false)) : set(true));

	return (
		<Button
			variant='light'
			color={on ? undefined : 'gray'}
			leftSection={on && have === total ? <TbCircleCheck /> : <TbDownload />}
			loading={busy}
			// The whole library's kept, there's nothing to undo here
			disabled={wholeLibrary}
			onClick={toggle}
		>
			{label}
		</Button>
	);
};
