import { ActionIcon } from '@mantine/core';
import { ReactNode, useCallback, useEffect, useRef } from 'react';
import { Link, useLocation, useNavigate } from 'react-router';
import { TbChevronLeft, TbPlus } from 'react-icons/tb';
import { useAuth } from '../../utils/useAuth';
import { useOnline } from '../../utils/online';
import { ThemeButton, UploadsButton, isActive, navItems, openAddSongs } from './nav';
import { slide, useSwipe } from '../../utils/gestures';
import * as classes from './Layout.css';

const TITLES: Record<string, string> = {
	'/': 'My Music',
	'/albums': 'Albums',
	'/artists': 'Artists',
	'/stats': 'Stats',
	'/import-cd': 'Import CD',
	'/settings': 'Settings',
};

export const MobileLayout = ({
	children,
	playbackManager,
}: {
	children?: ReactNode;
	playbackManager: ReactNode;
}) => {
	const { user } = useAuth({ allowAnon: true });
	const online = useOnline();
	const location = useLocation();
	const navigate = useNavigate();
	const { pathname } = location;
	const title = TITLES[pathname];
	const items = navItems(user, online);

	const main = useRef<HTMLElement>(null);
	useEffect(() => {
		main.current?.scrollTo(0, 0);
	}, [pathname]);

	// The app has no back button of its own
	const back = () => {
		if (location.key !== 'default') navigate(-1);
		else
			navigate(
				pathname.startsWith('/albums') || pathname.startsWith('/artists')
					? `/${pathname.split('/')[1]}`
					: '/',
			);
	};

	// The app's webview has no back swipe, so the page does it
	const edge = useSwipe({
		axes: ['x'],
		edge: true,
		disabled: title !== undefined,
		onMove: ({ dx, el }) => {
			slide(el, `translateX(${Math.max(dx, 0)}px)`);
			el.style.boxShadow = 'var(--mantine-shadow-xl)';
		},
		onEnd: ({ dx, v, el }) => {
			const done = () => {
				slide(el, '');
				el.style.boxShadow = '';
			};
			if (dx > 0 && v >= 0 && (dx > el.offsetWidth / 3 || v > 0.4)) {
				slide(el, 'translateX(100%)', true);
				window.setTimeout(() => {
					back();
					requestAnimationFrame(done);
				}, 200);
			} else {
				slide(el, 'translateX(0)', true);
				window.setTimeout(done, 200);
			}
		},
	});

	// Kept the same, so the swipe's listeners stay put between renders
	const mainRef = useCallback(
		(el: HTMLElement | null) => {
			main.current = el;
			edge(el);
		},
		[edge],
	);

	return (
		<div className={classes.mobile}>
			<header className={classes.topBar}>
				{title === undefined && (
					<ActionIcon size='lg' aria-label='Back' onClick={back}>
						<TbChevronLeft size={24} />
					</ActionIcon>
				)}
				<div className={classes.topTitle}>{title}</div>
				{user?.admin && (
					<ActionIcon size='lg' aria-label='Add songs' onClick={() => openAddSongs()}>
						<TbPlus size={20} />
					</ActionIcon>
				)}
				<UploadsButton />
				<ThemeButton />
			</header>
			<main ref={mainRef} className={classes.mobileMain}>{children}</main>
			<div className={classes.bottom}>
				{playbackManager}
				{!!items.length && (
					<nav className={classes.tabs}>
						{items.map((item) => (
							<Link
								key={item.path}
								to={item.path}
								className={classes.tab}
								data-active={isActive(item, pathname) || undefined}
							>
								<span className={classes.tabIcon}>{item.icon}</span>
								{item.label}
							</Link>
						))}
					</nav>
				)}
			</div>
		</div>
	);
};
