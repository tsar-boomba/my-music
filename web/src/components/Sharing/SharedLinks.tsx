import { Center, Loader, Stack, Text, Title } from '@mantine/core';
import { useAuth } from '../../utils/useAuth';
import { useShares } from '../../utils/shares';
import { LoadError } from '../LoadError';
import { ShareRow } from './ShareRow';

/** The user's own links, nothing until there are some */
export const SharedLinks = () => {
	const { data: shares } = useShares();
	if (!shares?.length) return null;
	return (
		<Stack gap='xs'>
			<Title order={4}>Shared Links</Title>
			<div>
				{shares.map((share) => (
					<ShareRow key={share.token} share={share} titled mine />
				))}
			</div>
		</Stack>
	);
};

/** Everyone's, for admins */
export const AllSharedLinks = () => {
	const { user } = useAuth({ admin: true });
	const { data: shares, error } = useShares(true);
	if (error) return <LoadError error={error} />;
	if (!shares || !user) {
		return (
			<Center p='md'>
				<Loader />
			</Center>
		);
	}
	return (
		<Stack align='center' p='md'>
			{!shares.length && <Text c='dimmed'>Songs, albums and playlists shared by link show up here</Text>}
			<Stack gap={0} w='100%' maw={560}>
				{shares.map((share) => (
					<ShareRow key={share.token} share={share} titled mine={share.username === user.username} />
				))}
			</Stack>
		</Stack>
	);
};
