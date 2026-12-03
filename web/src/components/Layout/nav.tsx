import { ActionIcon, useMantineColorScheme } from '@mantine/core';
import { useMediaQuery } from '@mantine/hooks';
import { openModal } from '@mantine/modals';
import { ReactNode } from 'react';
import { TbDisc, TbHome2, TbMicrophone2, TbMoon, TbSettings, TbSun } from 'react-icons/tb';
import { AddSongModal } from '../AddSongModal';
import { User } from '../../types/User';

export const MOBILE_WIDTH = 600;

/** Right on the first render, so the layout doesn't flash */
export const useIsMobile = () =>
	useMediaQuery(`(max-width: ${MOBILE_WIDTH}px)`, undefined, {
		getInitialValueInEffect: false,
	}) ?? false;

export type NavItem = { label: string; path: string; icon: ReactNode };

const NAV: NavItem[] = [
	{ label: 'Home', path: '/', icon: <TbHome2 /> },
	{ label: 'Albums', path: '/albums', icon: <TbDisc /> },
	{ label: 'Artists', path: '/artists', icon: <TbMicrophone2 /> },
	{ label: 'Settings', path: '/settings', icon: <TbSettings /> },
];

/** Only admins get around the library, others just have home */
export const navItems = (user: User | undefined): NavItem[] => (!user || user.admin ? NAV : []);

/** Albums/1 is under albums, tags and playlists are under home */
export const isActive = (item: NavItem, pathname: string) =>
	item.path === '/'
		? !NAV.some((other) => other.path !== '/' && pathname.startsWith(other.path))
		: pathname.startsWith(item.path);

export const openAddSongs = () => openModal({ title: 'Add Songs', size: 'xl', children: <AddSongModal /> });

export const ThemeButton = () => {
	const { colorScheme, toggleColorScheme } = useMantineColorScheme({
		keepTransitions: true,
	});
	return (
		<ActionIcon size='lg' aria-label='Toggle theme' onClick={() => toggleColorScheme()}>
			{colorScheme === 'dark' ? <TbSun size={20} /> : <TbMoon size={20} />}
		</ActionIcon>
	);
};
