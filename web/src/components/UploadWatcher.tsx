import { Button, Group, Progress, Stack, Text } from '@mantine/core';
import { notifications } from '@mantine/notifications';
import { useEffect, useRef } from 'react';
import { useAuth } from '../utils/useAuth';
import { mutate } from 'swr';
import {
	discardUpload,
	isBusy,
	sessionProgress,
	uploadTitle,
	useUploads,
	watching,
} from './AddSongModal/uploadMusic';
import { openAddSongs } from './Layout/nav';
import { UploadSession } from '../types/UploadSession';

const id = (upload: UploadSession) => `upload-${upload.id}`;
const REMINDER = 'uploads-waiting';

/** Progress hidden by hand, until it finishes */
const hidden = new Set<number>();

const hide = (upload: UploadSession) => {
	hidden.add(upload.id);
	notifications.hide(id(upload));
};

const cancel = async (upload: UploadSession) => {
	notifications.hide(id(upload));
	await discardUpload(upload.id).catch(console.error);
	mutate('/uploads');
};

const review = (notification: string, uploadId?: number) => {
	notifications.hide(notification);
	openAddSongs(uploadId);
};

/** Notifies about uploads downloading on the server, and when they're ready */
export const UploadWatcher = () => {
	const { user } = useAuth({ allowAnon: true });
	const { data: uploads } = useUploads(!!user?.admin);
	/** Seen downloading, so finishing is worth a notification */
	const busy = useRef(new Set<number>());
	const reminded = useRef(false);

	useEffect(() => {
		if (!uploads) return;
		const shown = uploads.filter((u) => !watching.has(u.id));

		for (const upload of shown) {
			const progress = sessionProgress(upload);
			if (progress) {
				const notification = {
					id: id(upload),
					title: uploadTitle(upload),
					loading: true,
					autoClose: false as const,
					withCloseButton: false,
					message: (
						<Stack gap={6}>
							<Text size='sm' c='dimmed'>
								{progress.label}
							</Text>
							<Progress size='sm' value={progress.percent ?? 100} animated={progress.percent == null} />
							<Group gap='xs'>
								<Button size='xs' variant='light' color='gray' onClick={() => hide(upload)}>
									Hide
								</Button>
								<Button size='xs' variant='light' color='gray' onClick={() => cancel(upload)}>
									Cancel
								</Button>
							</Group>
						</Stack>
					),
				};
				if (!hidden.has(upload.id)) {
					if (busy.current.has(upload.id)) notifications.update(notification);
					else notifications.show(notification);
				}
				busy.current.add(upload.id);
			} else if (busy.current.delete(upload.id)) {
				const ready = upload.files.filter((f) => f.status === 'ready' && f.meta).length;
				// A hidden one's notification is gone, so it's shown anew
				const notify = hidden.delete(upload.id) ? notifications.show : notifications.update;
				notify({
					id: id(upload),
					title: uploadTitle(upload),
					color: ready ? 'green' : 'red',
					loading: false,
					autoClose: 15000,
					withCloseButton: true,
					message: ready ? (
						<Stack gap={6} align='start'>
							<Text size='sm'>{ready} ready to add</Text>
							<Button size='xs' variant='light' onClick={() => review(id(upload), upload.id)}>
								Review
							</Button>
						</Stack>
					) : (
						upload.files.find((f) => f.error)?.error ?? 'Nothing to add'
					),
				});
			}
		}
		// The dialog took it over, or it was discarded
		for (const uploadId of [...busy.current]) {
			if (!shown.some((u) => u.id === uploadId && u.files.some(isBusy))) {
				busy.current.delete(uploadId);
				notifications.hide(`upload-${uploadId}`);
			}
		}

		// Once a visit, for ones left waiting
		const waiting = shown.filter((u) => !sessionProgress(u));
		if (!reminded.current && waiting.length) {
			notifications.show({
				id: REMINDER,
				title: waiting.length === 1 ? uploadTitle(waiting[0]) : `${waiting.length} uploads`,
				autoClose: 15000,
				message: (
					<Stack gap={6} align='start'>
						<Text size='sm'>Waiting to be added</Text>
						<Button
							size='xs'
							variant='light'
							onClick={() => review(REMINDER, waiting.length === 1 ? waiting[0].id : undefined)}
						>
							Review
						</Button>
					</Stack>
				),
			});
		}
		reminded.current = true;
	}, [uploads]);

	return null;
};
