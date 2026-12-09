import { ActionIcon, Box, Button, Center, Group, Stack, Text } from '@mantine/core';
import {
	DragDropContext,
	Draggable,
	DraggableProvided,
	DraggableStateSnapshot,
	Droppable,
	DropResult,
} from '@hello-pangea/dnd';
import { ReactNode, useEffect, useState } from 'react';
import { TbGripVertical, TbX } from 'react-icons/tb';
import { player } from '../../player';
import type { QueueView } from '../../player/bindings';
import { artistNames, useLibrary } from '../../utils/maps';
import { usePlayerQueue, usePlayingTrackId, useSessionSongs } from './PlaybackManager';
import { AlbumCover } from './AlbumCover';
import * as classes from '../Library/Library.css';

/** Loaded songs past this aren't drawn, a whole library is thousands */
const SHOWN = 100;

const moved = <T,>(list: T[], from: number, to: number) => {
	const next = [...list];
	const [item] = next.splice(from, 1);
	next.splice(to, 0, item);
	return next;
};

/** What plays next: the user's queue, then the rest of what was loaded. Each reorders on its own */
export const Queue = () => {
	const { library } = useLibrary();
	const view = usePlayerQueue();
	const [songs] = useSessionSongs();
	const playingId = usePlayingTrackId();
	// The app's player answers a moment later, this holds the move until then
	const [shown, setShown] = useState<QueueView>(view);
	useEffect(() => setShown(view), [view]);

	if (!library) return null;

	const row = (trackId: number, onPlay: () => void, onRemove?: () => void, handle?: ReactNode) => {
		const track = library.tracks.get(trackId);
		const album = track?.albumId != null ? library.albums.get(track.albumId) : undefined;
		return (
			<div role='button' className={classes.row} onClick={onPlay}>
				{handle}
				{track && <AlbumCover track={track} album={album} w={40} size={100} radius='sm' />}
				<Box flex={1} miw={0}>
					<Text size='sm' truncate>
						{track?.title ?? 'Deleted song'}
					</Text>
					<Text size='xs' c='dimmed' truncate>
						{track ? artistNames(library, track) : ''}
					</Text>
				</Box>
				{onRemove && (
					<ActionIcon
						aria-label='Remove'
						onClick={(e) => {
							e.stopPropagation();
							onRemove();
						}}
					>
						<TbX size={16} />
					</ActionIcon>
				)}
			</div>
		);
	};

	const list = (queued: boolean, ids: { key: string; id: number; trackId: number }[]) => {
		const item = (i: number, drag: DraggableProvided, state: DraggableStateSnapshot) => (
			<div
				ref={drag.innerRef}
				{...drag.draggableProps}
				// Above the drawer, the dragged one is drawn on the page
				style={{
					...drag.draggableProps.style,
					...(state.isDragging && {
						zIndex: 1000,
						background: 'var(--mantine-color-body)',
						borderRadius: 'var(--mantine-radius-md)',
						boxShadow: 'var(--mantine-shadow-md)',
					}),
				}}
			>
				{row(
					ids[i].trackId,
					() => player.send({ type: 'playQueued', queued, index: i, id: ids[i].id }),
					() => player.send({ type: 'removeQueued', queued, index: i, id: ids[i].id }),
					<Center
						{...drag.dragHandleProps}
						c='dimmed'
						px={4}
						style={{ alignSelf: 'stretch', touchAction: 'none' }}
						onClick={(e) => e.stopPropagation()}
					>
						<TbGripVertical />
					</Center>,
				)}
			</div>
		);
		return (
			<Droppable
				droppableId={queued ? 'queued' : 'next'}
				type={queued ? 'queued' : 'next'}
				// The drawer slides in with a transform, which throws off a dragged row drawn inside it
				renderClone={(drag, state, rubric) => item(rubric.source.index, drag, state)}
			>
				{(provided) => (
					<div ref={provided.innerRef} {...provided.droppableProps}>
						{ids.map(({ key }, i) => (
							<Draggable key={key} draggableId={key} index={i}>
								{(drag, state) => item(i, drag, state)}
							</Draggable>
						))}
						{provided.placeholder}
					</div>
				)}
			</Droppable>
		);
	};

	// Types keep each list's songs in it
	const onDragEnd = ({ source, destination, type }: DropResult) => {
		if (!destination || destination.index === source.index) return;
		const queued = type === 'queued';
		setShown(
			queued
				? { ...shown, queued: moved(shown.queued, source.index, destination.index) }
				: { ...shown, upcoming: moved(next, source.index, destination.index) },
		);
		// By id, a song ending meanwhile shifts the list
		const idAt = (i: number) => (queued ? shown.queued[i]?.id : next[i]?.id);
		player.send({
			type: 'moveQueued',
			queued,
			from: source.index,
			to: destination.index,
			id: idAt(source.index),
			toId: idAt(destination.index),
		});
	};

	// Older apps only say where in the loaded songs, which the page kept too
	const next =
		shown.upcoming ??
		shown.next.slice(0, SHOWN).flatMap((id) => {
			const song = songs[id];
			return song ? [{ id, trackId: song.id }] : [];
		});

	return (
		<Stack gap='md'>
			{playingId != null && (
				<div>
					<Text fw={600} mb={4}>
						Now playing
					</Text>
					{row(playingId, () => {})}
				</div>
			)}
			<DragDropContext onDragEnd={onDragEnd}>
				{shown.queued.length > 0 && (
					<div>
						<Group justify='space-between' mb={4}>
							<Text fw={600}>Next in queue</Text>
							<Button size='compact-xs' variant='subtle' onClick={() => player.send({ type: 'clearQueued' })}>
								Clear
							</Button>
						</Group>
						{list(
							true,
							shown.queued.map((q) => ({ key: `q-${q.id}`, id: q.id, trackId: q.item.trackId })),
						)}
					</div>
				)}
				{next.length > 0 && (
					<div>
						<Text fw={600} mb={4}>
							Next up
						</Text>
						{list(
							false,
							next.map((song) => ({ key: `n-${song.id}`, ...song })),
						)}
						{shown.next.length > SHOWN && (
							<Text size='sm' c='dimmed' ta='center' mt='xs'>
								And {shown.next.length - SHOWN} more
							</Text>
						)}
					</div>
				)}
			</DragDropContext>
			{!shown.queued.length && !next.length && (
				<Text c='dimmed' ta='center'>
					Nothing next
				</Text>
			)}
		</Stack>
	);
};
