import { ActionIcon, CopyButton, Group, Stack, Switch, Text, Tooltip } from '@mantine/core';
import { notifications } from '@mantine/notifications';
import { useState } from 'react';
import { TbCheck, TbCopy } from 'react-icons/tb';
import { mutate } from 'swr';
import { apiSend, apiUrl } from '../api';
import { useOnline } from '../utils/online';
import { useServerOrigin } from '../utils/serverOrigin';
import { useAuth } from '../utils/useAuth';

/** Opting in to anyone seeing what you play, for something like a now playing card on your site */
export const PublicListening = () => {
	const { user } = useAuth();
	const origin = useServerOrigin();
	const [saving, setSaving] = useState(false);
	const online = useOnline();
	if (!user || !online) return null;
	const url = `${origin}/api/public/${encodeURIComponent(user.username)}`;

	const set = async (on: boolean) => {
		setSaving(true);
		try {
			await apiSend('/me/public-listening', 'PUT', on);
			await mutate(apiUrl('/check-auth'));
		} catch (e) {
			notifications.show({ color: 'red', message: e instanceof Error ? e.message : String(e) });
		} finally {
			setSaving(false);
		}
	};

	return (
		<Stack gap='xs'>
			<Switch
				label='Share what I listen to'
				description='Anyone with the link sees the song playing and the last ones played'
				checked={user.publicListening}
				disabled={saving}
				onChange={(e) => set(e.currentTarget.checked)}
			/>
			{user.publicListening && origin && (
				<Group gap='xs' wrap='nowrap'>
					<Text size='sm' c='dimmed' truncate ff='monospace'>
						{url}
					</Text>
					<CopyButton value={url}>
						{({ copied, copy }) => (
							<Tooltip label={copied ? 'Copied' : 'Copy'}>
								<ActionIcon variant='subtle' color='gray' onClick={copy} aria-label='Copy'>
									{copied ? <TbCheck /> : <TbCopy />}
								</ActionIcon>
							</Tooltip>
						)}
					</CopyButton>
				</Group>
			)}
		</Stack>
	);
};
