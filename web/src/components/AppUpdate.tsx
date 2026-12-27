import { Button, Stack, Text } from '@mantine/core';
import { notifications } from '@mantine/notifications';
import { useEffect } from 'react';
import { IN_APP } from '../inApp';
import { sending } from './AddSongModal/uploadMusic';

const NOTIFICATION = 'app-update';

/** Something a reload would lose: a dialog or a CD being named, or files being sent */
const busy = () =>
	!!sending.size || location.pathname === '/import-cd' || !!document.querySelector('[role=dialog], input:focus');

/** The app copied a newer version of the pages: a reload shows it, on its own once the app's away */
export const AppUpdate = () => {
	useEffect(() => {
		if (!IN_APP) return;
		let stopped = false;
		let unlisten: (() => void) | undefined;
		const reload = async () => {
			const { commands } = await import('../player/bindings');
			await commands.useNewWeb().catch(() => {});
			location.reload();
		};
		const away = () => {
			if (document.hidden && !busy()) reload();
		};
		import('../player/bindings')
			.then(({ events }) =>
				events.webUpdated.listen(() => {
					document.addEventListener('visibilitychange', away);
					notifications.show({
						id: NOTIFICATION,
						title: 'Update ready',
						autoClose: false,
						message: (
							<Stack gap={6} align='start'>
								<Text size='sm'>It loads next time the app's in the background</Text>
								<Button size='xs' variant='light' onClick={reload}>
									Reload now
								</Button>
							</Stack>
						),
					});
				}),
			)
			.then((u) => (stopped ? u() : (unlisten = u)), console.error);
		return () => {
			stopped = true;
			unlisten?.();
			document.removeEventListener('visibilitychange', away);
		};
	}, []);
	return null;
};
