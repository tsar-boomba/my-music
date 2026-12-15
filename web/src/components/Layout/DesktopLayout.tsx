import { Box, Button, Group } from '@mantine/core';
import { ReactNode, useEffect, useRef } from 'react';
import { Link, useLocation } from 'react-router';
import { TbPlus } from 'react-icons/tb';
import { useAuth } from '../../utils/useAuth';
import { useOnline } from '../../utils/online';
import { ThemeButton, UploadsButton, isActive, navItems, openAddSongs } from './nav';
import * as classes from './Layout.css';

export const DesktopLayout = ({
	children,
	playbackManager,
}: {
	children?: ReactNode;
	playbackManager: ReactNode;
}) => {
	const { user } = useAuth({ allowAnon: true });
	const online = useOnline();
	const { pathname } = useLocation();
	const main = useRef<HTMLElement>(null);

	useEffect(() => {
		main.current?.scrollTo(0, 0);
	}, [pathname]);

	return (
		<div className={classes.desktop}>
			<nav className={classes.sidebar}>
				<Link to='/' className={classes.brand}>
					My Music
				</Link>
				{navItems(user, online).map((item) => (
					<Link
						key={item.path}
						to={item.path}
						className={classes.navLink}
						data-active={isActive(item, pathname) || undefined}
					>
						{item.icon}
						{item.label}
					</Link>
				))}
				<Box flex={1} />
				<Group justify='space-between' wrap='nowrap' gap='xs'>
					{user?.admin ? (
						<Button variant='light' size='xs' leftSection={<TbPlus />} onClick={() => openAddSongs()}>
							Add Songs
						</Button>
					) : (
						<div />
					)}
					<Group gap={4} wrap='nowrap'>
						<UploadsButton />
						<ThemeButton />
					</Group>
				</Group>
			</nav>
			<main className={classes.main} ref={main}>
				<div className={classes.content}>{children}</div>
			</main>
			<div className={classes.playerRow}>{playbackManager}</div>
		</div>
	);
};
