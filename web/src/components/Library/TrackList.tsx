import { ActionIcon, Box, Center, Checkbox, Menu, Text } from '@mantine/core';
import { modals } from '@mantine/modals';
import { notifications } from '@mantine/notifications';
import { Fragment, ReactNode, useEffect, useRef, useState } from 'react';
import { DragDropContext, Draggable, Droppable } from '@hello-pangea/dnd';
import { TbCircleCheckFilled, TbDots, TbListCheck, TbDownload, TbGripVertical, TbInfoCircle, TbPlaylist, TbPlaylistAdd, TbShare, TbTrash, TbX } from 'react-icons/tb';
import { openShare } from '../Sharing/ShareModal';
import { usePlayback, usePlayingTrackId } from '../Playback';
import { AlbumCover } from '../Playback/AlbumCover';
import { LibraryTrack } from '../../types/LibraryTrack';
import { apiSend } from '../../api';
import { artistNames, useLibrary } from '../../utils/maps';
import { useAuth } from '../../utils/useAuth';
import { downloadSize, formatSize, isPinned, setPinned, useDownloads, usePlayable } from '../../utils/downloads';
import { confirmRemoveDownload } from '../DownloadButton';
import { openSongDetailModal } from '../SongDetailModal/SongDetailModal';
import { openAddToPlaylist } from '../Playlists/AddToPlaylistModal';
import { refreshPlaylists } from '../../utils/playlists';
import { showError } from '../../utils/showError';
import { buzz, pressKeys, slide, useSwipe } from '../../utils/gestures';
import { useIsMobile } from '../Layout';
import { SelectionBar } from './Selection';
import * as classes from './Library.css';

/** Rows rendered at first, and added each time the end comes near */
const BATCH = 60;

const formatDuration = (ms: number) => {
	const seconds = Math.round(ms / 1000);
	return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`;
};

/** For lists the songs can be moved around in, by index since songs can repeat */
export type ListActions = {
	reorder: (from: number, to: number) => void;
	remove: (indices: number[]) => void;
};

/** Stable while dragging, a repeated song is told apart by which repeat it is */
const dragIds = (tracks: LibraryTrack[]) => {
	const seen = new Map<number, number>();
	return tracks.map((track) => {
		const n = seen.get(track.id) ?? 0;
		seen.set(track.id, n + 1);
		return `${track.id}-${n}`;
	});
};

/** Clicking a track plays the whole list from it. Numbered lists are an album's, so no covers */
export const TrackList = ({
	tracks,
	numbered,
	actions,
	detail,
}: {
	tracks: LibraryTrack[];
	numbered?: boolean;
	actions?: ListActions;
	/** Shown instead of the duration */
	detail?: (track: LibraryTrack, index: number) => ReactNode;
}) => {
	const { startSession, prepare } = usePlayback();
	const { library } = useLibrary();
	const { user } = useAuth({ allowAnon: true });
	const playingId = usePlayingTrackId();
	const { ids: downloaded } = useDownloads();
	const playable = usePlayable();
	const mobile = useIsMobile();
	const [limit, setLimit] = useState(BATCH);
	// Songs picked to do something to all at once, by id. Null when not picking
	const [selected, setSelected] = useState<Set<number> | null>(null);
	const toggle = (id: number) =>
		setSelected((s) => {
			const next = new Set(s);
			if (!next.delete(id)) next.add(id);
			return next;
		});

	useEffect(() => {
		if (!selected) return;
		const onKey = (e: KeyboardEvent) => e.key === 'Escape' && setSelected(null);
		window.addEventListener('keydown', onKey);
		return () => window.removeEventListener('keydown', onKey);
	}, [!selected]);
	const end = useRef<HTMLDivElement>(null);

	// Long lists render as they're scrolled to, not all at once
	useEffect(() => {
		if (!end.current) return;
		const observer = new IntersectionObserver(
			([entry]) => entry.isIntersecting && setLimit((n) => n + BATCH * 2),
			{ rootMargin: '1000px' },
		);
		observer.observe(end.current);
		return () => observer.disconnect();
	}, [limit >= tracks.length]);

	const row = (track: LibraryTrack, i: number, handle?: ReactNode, dragging?: boolean) => {
		const album = track.albumId != null ? library?.albums.get(track.albumId) : undefined;
		const artists = library ? artistNames(library, track) : '';
		const isPlaying = track.id === playingId;
		const unavailable = !playable(track.id);
		return (
			<SwipeRow key={`${track.id}-${i}`} track={track} enabled={mobile && !selected} menu={!!user && !selected}>
				<div
					role='button'
					tabIndex={0}
					onKeyDown={pressKeys}
					className={classes.row}
					data-dragging={dragging || undefined}
					data-selected={selected?.has(track.id) || undefined}
					data-unavailable={(!selected && unavailable) || undefined}
					// Downloading starts while it's pressed, so it plays sooner on the click
					onPointerDown={(e) =>
						!selected && !unavailable && e.button === 0 && prepare({ id: track.id, title: track.title })
					}
					onClick={() =>
						selected ? toggle(track.id) : !unavailable && startSession({ songs: tracks, start: i })
					}
				>
					{handle}
					{selected && <Checkbox checked={selected.has(track.id)} readOnly tabIndex={-1} style={{ pointerEvents: 'none' }} />}
					{numbered ? (
						<Text
							c={isPlaying ? undefined : 'dimmed'}
							w={24}
							ta='right'
							size='sm'
							className={isPlaying ? classes.playing : undefined}
						>
							{track.trackNo ?? ''}
						</Text>
					) : (
						<AlbumCover track={track} album={album} w={44} size={100} radius='sm' />
					)}
					<Box flex={1} miw={0}>
						<Text truncate className={isPlaying ? classes.playing : undefined}>
							{track.title}
						</Text>
						{!!artists && (
							<Text size='sm' c='dimmed' truncate>
								{numbered ? artists : [artists, album?.title].filter(Boolean).join(' · ')}
							</Text>
						)}
					</Box>
					{downloaded.has(track.id) && (
						<TbCircleCheckFilled aria-label='Downloaded' color='var(--mantine-color-dimmed)' style={{ flexShrink: 0 }} />
					)}
					{detail ? (
						<Text size='sm' c='dimmed'>
							{detail(track, i)}
						</Text>
					) : (
						track.durationMs != null && (
							<Text size='sm' c='dimmed' visibleFrom='xs'>
								{formatDuration(track.durationMs)}
							</Text>
						)
					)}
					{user && !selected && (
						<TrackMenu track={track} index={i} actions={actions} onSelect={() => setSelected(new Set([track.id]))} />
					)}
				</div>
			</SwipeRow>
		);
	};

	const bar = selected && (
		<SelectionBar tracks={tracks} selected={selected} setSelected={setSelected} actions={actions} />
	);

	if (!actions) {
		// An album on more than one disc says where each starts
		const discs = numbered && new Set(tracks.map((t) => t.discNo ?? 1)).size > 1;
		return (
			<div>
				{bar}
				{tracks.slice(0, limit).map((track, i) =>
					discs && (i === 0 || (tracks[i - 1].discNo ?? 1) !== (track.discNo ?? 1)) ? (
						<Fragment key={`${track.id}-${i}`}>
							<Text size='sm' fw={600} c='dimmed' px='xs' pt={i ? 'md' : 0} pb={4}>
								Disc {track.discNo ?? 1}
							</Text>
							{row(track, i)}
						</Fragment>
					) : (
						row(track, i)
					),
				)}
				{limit < tracks.length && <div ref={end} />}
			</div>
		);
	}

	const ids = dragIds(tracks);
	return (
		<>
			{bar}
			<DragDropContext
				onDragEnd={({ source, destination }) => {
					if (destination && destination.index !== source.index) {
						actions.reorder(source.index, destination.index);
					}
				}}
			>
				<Droppable droppableId='tracks'>
					{(provided) => (
						<div ref={provided.innerRef} {...provided.droppableProps}>
							{tracks.map((track, i) => (
								<Draggable key={ids[i]} draggableId={ids[i]} index={i}>
									{(drag, state) => (
										<div ref={drag.innerRef} {...drag.draggableProps}>
											{row(
												track,
												i,
												<Center
													{...drag.dragHandleProps}
													c='dimmed'
													px={4}
													style={{ alignSelf: 'stretch', touchAction: 'none' }}
													onClick={(e) => e.stopPropagation()}
												>
													<TbGripVertical />
												</Center>,
												state.isDragging,
											)}
										</div>
									)}
								</Draggable>
							))}
							{provided.placeholder}
						</div>
					)}
				</Droppable>
			</DragDropContext>
		</>
	);
};

/** Pulled past this, letting go adds the song */
const QUEUE_AT = 80;

/** Swiped right adds to the queue, held opens the menu. Touch only */
const SwipeRow = ({
	track,
	enabled,
	menu,
	children,
}: {
	track: LibraryTrack;
	enabled: boolean;
	menu: boolean;
	children: ReactNode;
}) => {
	const { addToQueue } = usePlayback();
	const [revealed, setRevealed] = useState(false);
	const armed = useRef(false);
	const content = (el: HTMLElement) => el.lastElementChild as HTMLElement;

	const swipe = useSwipe({
		axes: ['x'],
		disabled: !enabled,
		onMove: ({ dx, el }) => {
			setRevealed(true);
			// Harder to pull the further it goes
			const x = dx <= 0 ? 0 : dx < QUEUE_AT ? dx : QUEUE_AT + (dx - QUEUE_AT) / 3;
			slide(content(el), `translateX(${x}px)`);
			if (armed.current !== dx >= QUEUE_AT) {
				armed.current = dx >= QUEUE_AT;
				if (armed.current) buzz();
				el.toggleAttribute('data-armed', armed.current);
			}
		},
		onEnd: ({ el }) => {
			slide(content(el), 'translateX(0)', true);
			if (armed.current) {
				addToQueue([{ id: track.id, title: track.title }]);
				notifications.show({ message: `Added ${track.title} to queue`, autoClose: 2000 });
			}
			armed.current = false;
			window.setTimeout(() => {
				el.removeAttribute('data-armed');
				setRevealed(false);
			}, 200);
		},
		// The row's own menu, as if its button was tapped
		onLongPress: menu
			? (target) =>
					target.closest(`.${classes.swipe}`)?.querySelector<HTMLElement>('[data-track-menu]')?.click()
			: undefined,
	});

	return (
		<div ref={swipe} className={classes.swipe}>
			{revealed && (
				<div className={classes.swipeReveal}>
					<TbPlaylist size={22} />
				</div>
			)}
			<div className={classes.swipeContent}>{children}</div>
		</div>
	);
};

type MenuProps = {
	track: LibraryTrack;
	index: number;
	actions?: ListActions;
	/** Starts picking songs, this one first */
	onSelect: () => void;
};

/** Just a button until it's first tapped, a menu per row makes long lists slow */
const TrackMenu = (props: MenuProps) => {
	const [armed, setArmed] = useState(false);
	if (armed) return <OpenTrackMenu {...props} />;
	return (
		<ActionIcon
			size='lg'
			aria-label='More'
			data-track-menu
			onClick={(e) => {
				e.stopPropagation();
				setArmed(true);
			}}
		>
			<TbDots size={18} />
		</ActionIcon>
	);
};

const OpenTrackMenu = ({ track, index, actions, onSelect }: MenuProps) => {
	const { library, mutate } = useLibrary();
	const { user } = useAuth({ allowAnon: true });
	const { addToQueue } = usePlayback();
	const { status, ids } = useDownloads();
	const album = track.albumId != null ? library?.albums.get(track.albumId) : undefined;
	const pin = { type: 'track' as const, id: track.id };
	const pinned = !!status && isPinned(status, pin);

	const confirmDelete = () =>
		modals.openConfirmModal({
			title: `Delete ${track.title}`,
			centered: true,
			children: <Text size='sm'>Are you sure you want to delete this song?</Text>,
			labels: { confirm: 'Delete', cancel: 'Cancel' },
			confirmProps: { color: 'red' },
			onConfirm: async () => {
				try {
					await apiSend(`/tracks/${track.id}`, 'DELETE');
					// Gone from playlists too. What's playing skips it when it comes up
					await Promise.all([mutate(), refreshPlaylists()]);
				} catch (e) {
					showError(e);
				}
			},
		});

	const item = (icon: ReactNode, label: string, onClick: () => void, color?: string) => (
		<Menu.Item leftSection={icon} c={color} onClick={onClick}>
			{label}
		</Menu.Item>
	);

	if (!user) return null;
	return (
		<Menu position='bottom-end' defaultOpened>
			<Menu.Target>
				<ActionIcon size='lg' aria-label='More' data-track-menu onClick={(e) => e.stopPropagation()}>
					<TbDots size={18} />
				</ActionIcon>
			</Menu.Target>
			<Menu.Dropdown onClick={(e) => e.stopPropagation()}>
				{item(<TbInfoCircle />, 'Details', () => openSongDetailModal({ track, album }))}
				{item(<TbPlaylist />, 'Add to Queue', () => addToQueue([{ id: track.id, title: track.title }]))}
				{item(<TbPlaylistAdd />, 'Add to Playlist', () => openAddToPlaylist([track.id]))}
				{item(<TbShare />, 'Share', () => openShare({ kind: 'track', id: track.id, title: track.title }))}
				{/* Kept some other way, an album or playlist, says nothing here */}
				{status &&
					(pinned
						? item(<TbX />, 'Remove Download', () =>
								confirmRemoveDownload(track.title, () => setPinned(pin, false)),
							)
						: !ids.has(track.id) &&
							item(<TbDownload />, `Download · ${formatSize(downloadSize([track], status.originals))}`, () =>
								setPinned(pin, true).catch(console.error),
							))}
				{actions && item(<TbX />, 'Remove from Playlist', () => actions.remove([index]))}
				{item(<TbListCheck />, 'Select', onSelect)}
				{user.admin && item(<TbTrash />, 'Delete', confirmDelete, 'red')}
			</Menu.Dropdown>
		</Menu>
	);
};
