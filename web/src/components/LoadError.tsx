import { Center, Stack, Text } from '@mantine/core';
import { TbCloudOff } from 'react-icons/tb';
import { OfflineError } from '../api';
import { useOnline } from '../utils/online';

/** Why something didn't load. Offline, that it needs the server and loads once it's back */
export const LoadError = ({ error }: { error: unknown }) => {
	const online = useOnline();
	if (!(error instanceof OfflineError) && online) {
		return (
			<Text c='red' p='md'>
				{String(error)}
			</Text>
		);
	}
	return (
		<Center p='xl'>
			<Stack align='center' gap={4}>
				<TbCloudOff size={32} />
				<Text fw={600}>This needs the server</Text>
				<Text size='sm' c='dimmed' ta='center'>
					It shows up once you're back online
				</Text>
			</Stack>
		</Center>
	);
};
