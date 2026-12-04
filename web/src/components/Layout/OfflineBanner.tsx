import { Button, Group, Text } from '@mantine/core';
import { useState } from 'react';
import { TbCloudOff } from 'react-icons/tb';
import { OFFLINE } from '../../inApp';

/** Says it's offline, with a way back once the server's reachable */
export const OfflineBanner = () => {
	const [busy, setBusy] = useState(false);
	const [error, setError] = useState('');
	if (!OFFLINE) return null;

	const goOnline = async () => {
		setBusy(true);
		setError('');
		try {
			const { commands } = await import('../../player/bindings');
			await commands.goOnline();
		} catch (e) {
			setError(String(e));
		} finally {
			setBusy(false);
		}
	};

	return (
		<Group justify='space-between' wrap='nowrap' px='md' py='xs' bg='var(--mantine-color-default-hover)'>
			<Group gap='xs' wrap='nowrap' miw={0}>
				<TbCloudOff style={{ flexShrink: 0 }} />
				<Text size='sm' truncate>
					{error ? `Still offline, ${error}` : "Offline, playing what's downloaded"}
				</Text>
			</Group>
			<Button size='xs' variant='light' loading={busy} onClick={goOnline}>
				Go online
			</Button>
		</Group>
	);
};
