import { Button, Group, Progress, Stack, Text } from '@mantine/core';
import { notifications } from '@mantine/notifications';
import { useEffect, useRef } from 'react';
import { useAuth } from '../utils/useAuth';
import { mutate } from 'swr';
import {
	commitPercent,
	commitText,
	discardUpload,
	followed,
	isBusy,
	sessionProgress,
	uploadTitle,
	useUploads,
	watching,
} from './AddSongModal/uploadMusic';
import { openAddSongs } from './Layout/nav';
import { UploadSession } from '../types/UploadSession';

const id = (upload: UploadSession) => `upload-${upload.id}`;
const commitId = (uploadId: number) => `commit-${uploadId}`;
const REMINDER = 'uploads-waiting';

/** Notifications with progress hidden by hand, until it finishes */
const hidden = new Set<string>();

const hide = (notification: string) => {
	hidden.add(notification);
	notifications.hide(notification);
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

/** Notifies about uploads downloading or being added on the server, and when they're done */
export const UploadWatcher = () => {
	const { user } = useAuth({ allowAnon: true });
	const { data: uploads } = useUploads(!!user?.admin);
	/** Seen downloading, so finishing is worth a notification */
	const busy = useRef(new Set<number>());
	/** Adding notifications up now */
	const adding = useRef(new Set<number>());

	useEffect(() => {
		if (!uploads) return;
		for (const upload of uploads) {
			// The dialog shows its own
			if (watching.has(upload.id) || !upload.adding) continue;
			const progress = upload.adding;
			const notification = {
				id: commitId(upload.id),
				title: progress.title,
				loading: true,
				autoClose: false as const,
				withCloseButton: false,
				message: (
					<Stack gap={6}>
						<Text size='sm' c='dimmed'>
							{commitText(progress)}
						</Text>
						<Progress size='sm' value={commitPercent(progress)} />
						<Group gap='xs'>
							<Button size='xs' variant='light' color='gray' onClick={() => hide(commitId(upload.id))}>
								Hide
							</Button>
						</Group>
					</Stack>
				),
			};
			if (!hidden.has(commitId(upload.id))) {
				if (adding.current.has(upload.id)) notifications.update(notification);
				else notifications.show(notification);
				adding.current.add(upload.id);
			}
			followed.set(upload.id, progress);
		}

		for (const [uploadId, progress] of [...followed]) {
			const upload = uploads.find((u) => u.id === uploadId);
			if (upload?.adding) continue;
			followed.delete(uploadId);
			// A hidden one's notification is gone, so it's shown anew
			const wasHidden = hidden.delete(commitId(uploadId));
			const notify = adding.current.delete(uploadId) && !wasHidden ? notifications.update : notifications.show;
			if (!upload) {
				mutate('/library');
				mutate('/assets');
				mutate('/playlists');
				notify({
					id: commitId(uploadId),
					title: progress.title,
					color: 'green',
					loading: false,
					autoClose: 8000,
					withCloseButton: true,
					message: `Added ${progress.filesTotal} ${progress.filesTotal === 1 ? 'song' : 'songs'}`,
				});
			} else {
				// Back with the rest to try again
				notify({
					id: commitId(uploadId),
					title: progress.title,
					color: 'red',
					loading: false,
					autoClose: 15000,
					withCloseButton: true,
					message: (
						<Stack gap={6} align='start'>
							<Text size='sm'>{upload.commitError ?? "Couldn't add it"}</Text>
							<Button size='xs' variant='light' onClick={() => review(commitId(uploadId), uploadId)}>
								Try again
							</Button>
						</Stack>
					),
				});
			}
		}
	}, [uploads]);
	const reminded = useRef(false);

	useEffect(() => {
		if (!uploads) return;
		const shown = uploads.filter((u) => !watching.has(u.id) && !u.adding);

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
								<Button size='xs' variant='light' color='gray' onClick={() => hide(id(upload))}>
									Hide
								</Button>
								<Button size='xs' variant='light' color='gray' onClick={() => cancel(upload)}>
									Cancel
								</Button>
							</Group>
						</Stack>
					),
				};
				if (!hidden.has(id(upload))) {
					if (busy.current.has(upload.id)) notifications.update(notification);
					else notifications.show(notification);
				}
				busy.current.add(upload.id);
			} else if (busy.current.delete(upload.id)) {
				const ready = upload.files.filter((f) => f.status === 'ready' && f.meta).length;
				// A hidden one's notification is gone, so it's shown anew
				const notify = hidden.delete(id(upload)) ? notifications.show : notifications.update;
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
			const failed = waiting.length === 1 ? waiting[0].commitError : null;
			notifications.show({
				id: REMINDER,
				title: waiting.length === 1 ? uploadTitle(waiting[0]) : `${waiting.length} uploads`,
				autoClose: 15000,
				message: (
					<Stack gap={6} align='start'>
						<Text size='sm' c={failed ? 'red' : undefined}>
							{failed ? `Couldn't add: ${failed}` : 'Waiting to be added'}
						</Text>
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
