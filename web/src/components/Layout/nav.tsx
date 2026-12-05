import { ActionIcon, Indicator, RingProgress, Tooltip, useMantineColorScheme } from '@mantine/core';
import { useMediaQuery } from '@mantine/hooks';
import { openModal } from '@mantine/modals';
import { ReactNode, Suspense, lazy } from 'react';
import useSWR from 'swr';
import { apiFetcher } from '../../api';
import { JobsStatus } from '../../types/JobsStatus';
import { TbChartBar, TbDisc, TbDownload, TbHome2, TbMicrophone2, TbMoon, TbSettings, TbSun } from 'react-icons/tb';
import { commitPercent, sessionProgress, useUploads } from '../AddSongModal/uploadMusic';
import { useAuth } from '../../utils/useAuth';
import { User } from '../../types/User';
import { OFFLINE } from '../../inApp';

export const MOBILE_WIDTH = 600;

/** Right on the first render, so the layout doesn't flash */
export const useIsMobile = () =>
	useMediaQuery(`(max-width: ${MOBILE_WIDTH}px)`, undefined, {
		getInitialValueInEffect: false,
	}) ?? false;

export type NavItem = { label: string; path: string; icon: ReactNode };

/** Jobs that need a look, polled slowly for admins */
export const useJobProblems = (enabled: boolean) =>
	useSWR<JobsStatus>(enabled ? '/jobs' : null, apiFetcher, { refreshInterval: 60_000 });

/** Marked when jobs have failed for good */
const SettingsIcon = () => {
	const { user } = useAuth({ allowAnon: true });
	const { data } = useJobProblems(!!user?.admin);
	const failed = data?.problems.some((p) => p.status === 'failed');
	return (
		<Indicator size={8} offset={2} color='red' disabled={!failed}>
			<TbSettings style={{ display: 'block' }} />
		</Indicator>
	);
};

const NAV: NavItem[] = [
	{ label: 'Home', path: '/', icon: <TbHome2 /> },
	{ label: 'Albums', path: '/albums', icon: <TbDisc /> },
	{ label: 'Artists', path: '/artists', icon: <TbMicrophone2 /> },
	{ label: 'Stats', path: '/stats', icon: <TbChartBar /> },
	{ label: 'Settings', path: '/settings', icon: <SettingsIcon /> },
];

/** Only admins get around the library, others just have home and their stats */
export const navItems = (user: User | undefined): NavItem[] =>
	// Offline is browsing what's downloaded
	OFFLINE
		? NAV.filter((item) => ['/', '/albums', '/artists'].includes(item.path))
		: !user || user.admin
			? NAV
			: NAV.filter((item) => item.path === '/' || item.path === '/stats');

/** Albums/1 is under albums, tags and playlists are under home */
export const isActive = (item: NavItem, pathname: string) =>
	item.path === '/'
		? !NAV.some((other) => other.path !== '/' && pathname.startsWith(other.path))
		: pathname.startsWith(item.path);

// Loaded when first opened
const AddSongModal = lazy(() => import('../AddSongModal').then((m) => ({ default: m.AddSongModal })));

/** With `resumeId`, straight to that upload */
export const openAddSongs = (resumeId?: number) =>
	openModal({
		title: 'Add Songs',
		size: 'xl',
		children: (
			<Suspense>
				<AddSongModal resumeId={resumeId} />
			</Suspense>
		),
	});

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

/** Only while uploads are unfinished: their progress, opening them */
export const UploadsButton = () => {
	const { user } = useAuth({ allowAnon: true });
	const { data: all = [] } = useUploads(!!user?.admin);
	if (!all.length) return null;
	const adding = all.flatMap((u) => u.adding ?? []);
	const uploads = all.filter((u) => !u.adding);

	const progress = [
		...uploads.map(sessionProgress).filter((p) => p !== null),
		...adding.map((a) => ({ percent: commitPercent(a) })),
	];
	const known = progress.filter((p) => p.percent !== null);
	const percent = known.length ? known.reduce((sum, p) => sum + p.percent!, 0) / known.length : 0;
	const label = adding.length
		? 'Adding songs'
		: progress.length
			? progress.length === 1
				? 'Downloading'
				: `${progress.length} downloading`
			: `${uploads.length === 1 ? 'An upload' : `${uploads.length} uploads`} waiting to be added`;

	return (
		<Tooltip label={label}>
			<ActionIcon size='lg' aria-label={label} onClick={() => openAddSongs()}>
				{progress.length ? (
					<RingProgress
						size={30}
						thickness={3}
						roundCaps
						sections={[{ value: percent, color: 'orange' }]}
						label={<TbDownload size={14} style={{ display: 'block', margin: 'auto' }} />}
					/>
				) : (
					<Indicator size={8} offset={2}>
						<TbDownload size={20} />
					</Indicator>
				)}
			</ActionIcon>
		</Tooltip>
	);
};
