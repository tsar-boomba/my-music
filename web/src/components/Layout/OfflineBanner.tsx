import { Group, Text } from '@mantine/core';
import { TbCloudOff } from 'react-icons/tb';
import { useOnline } from '../../utils/online';

/** Says the server can't be reached. It goes away on its own once it can */
export const OfflineBanner = () => {
	const online = useOnline();
	if (online) return null;
	return (
		<Group gap='xs' wrap='nowrap' px='md' py='xs' bg='var(--mantine-color-default-hover)'>
			<TbCloudOff style={{ flexShrink: 0 }} />
			<Text size='sm' truncate>
				Offline, playing what's downloaded
			</Text>
		</Group>
	);
};
