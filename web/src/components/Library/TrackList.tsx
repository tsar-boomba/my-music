import { ActionIcon, Center, Group, Menu, Paper, Stack, Text, UnstyledButton } from '@mantine/core';
import { modals } from '@mantine/modals';
import { ReactNode } from 'react';
import { DragDropContext, Draggable, Droppable } from '@hello-pangea/dnd';
import { TbDots, TbGripVertical, TbInfoCircle, TbPlaylistAdd, TbTrash, TbX } from 'react-icons/tb';
import { usePlayback } from '../Playback';
import { LibraryTrack } from '../../types/LibraryTrack';
import { apiSend } from '../../api';
import { useLibrary } from '../../utils/maps';
import { useAuth } from '../../utils/useAuth';
import { openSongDetailModal } from '../SongDetailModal/SongDetailModal';
import { openAddToPlaylist } from '../Playlists/AddToPlaylistModal';

const formatDuration = (ms: number) => {
	const seconds = Math.round(ms / 1000);
	return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`;
};

/** For lists the songs can be moved around in, by index since songs can repeat */
export type ListActions = {
	reorder: (from: number, to: number) => void;
	remove: (index: number) => void;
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

/** Clicking a track plays the whole list from it */
export const TrackList = ({
	tracks,
	numbered,
	wrap,
	actions,
}: {
	tracks: LibraryTrack[];
	numbered?: boolean;
	/** Flow songs side by side, like the old home page */
	wrap?: boolean;
	actions?: ListActions;
}) => {
	const { startSession } = usePlayback();
	const row = (track: LibraryTrack, i: number, handle?: ReactNode) => (
		<UnstyledButton key={`${track.id}-${i}`} w='100%' onClick={() => startSession({ songs: tracks, start: i })}>
			<Paper withBorder shadow='sm' p='sm'>
				<Group wrap='nowrap' justify='space-between'>
					<Group wrap='nowrap' gap='sm'>
						{handle}
						{numbered && (
							<Text c='dimmed' w={24} ta='right'>
								{track.trackNo ?? ''}
							</Text>
						)}
						<Text>{track.title}</Text>
					</Group>
					<Group wrap='nowrap' gap='xs'>
						{!wrap && track.durationMs != null && <Text c='dimmed'>{formatDuration(track.durationMs)}</Text>}
						<TrackMenu track={track} index={i} actions={actions} />
					</Group>
				</Group>
			</Paper>
		</UnstyledButton>
	);

	if (!actions) {
		const items = tracks.map((track, i) => row(track, i));
		return wrap ? <Group gap='sm'>{items}</Group> : <Stack gap='xs'>{items}</Stack>;
	}

	const ids = dragIds(tracks);
	return (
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
								{(drag) => (
									<div ref={drag.innerRef} {...drag.draggableProps} style={{ ...drag.draggableProps.style, paddingBottom: 'var(--mantine-spacing-xs)' }}>
										{row(
											track,
											i,
											<Center {...drag.dragHandleProps} c='dimmed' onClick={(e) => e.stopPropagation()}>
												<TbGripVertical />
											</Center>,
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
	);
};

const TrackMenu = ({
	track,
	index,
	actions,
}: {
	track: LibraryTrack;
	index: number;
	actions?: ListActions;
}) => {
	const { library, mutate } = useLibrary();
	const { user } = useAuth({ allowAnon: true });
	const { startSession } = usePlayback();
	const album = track.albumId != null ? library?.albums.get(track.albumId) : undefined;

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
					await mutate();
					startSession({ songs: [], start: 0 });
				} catch (e) {
					console.error(e);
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
		<Menu shadow='md'>
			<Menu.Target>
				<ActionIcon size='sm' variant='subtle' onClick={(e) => e.stopPropagation()}>
					<TbDots />
				</ActionIcon>
			</Menu.Target>
			<Menu.Dropdown onClick={(e) => e.stopPropagation()}>
				{item(<TbInfoCircle />, 'Details', () => openSongDetailModal({ track, album }))}
				{item(<TbPlaylistAdd />, 'Add to Playlist', () => openAddToPlaylist([track.id]))}
				{actions && item(<TbX />, 'Remove from Playlist', () => actions.remove(index))}
				{user.admin && item(<TbTrash />, 'Delete', confirmDelete, 'red')}
			</Menu.Dropdown>
		</Menu>
	);
};
