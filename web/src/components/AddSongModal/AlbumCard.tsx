import { Checkbox, Group, Image, NumberInput, Select, Stack, TagsInput, TextInput } from '@mantine/core';
import { TagNamesInput } from '../TagInputs';
import { apiUrl } from '../../api';
import { AddSongs } from './useAddSongs';

/** One album's songs, edited together */
export const AlbumCard = ({ add, group }: { add: AddSongs; group: string }) => {
	const { session, drafts, images, covers, setCovers, groupTags, setGroupTags, editDraft, editGroup } = add;
	const tracks = drafts.filter((d) => d.group === group);
	const first = tracks[0];
	const trackCover = tracks.find((d) => d.hasCover);
	const coverFileId = covers[group] ?? trackCover?.fileId;
	return (
		<Stack gap='xs'>
			<Group align='end' wrap='nowrap'>
				{coverFileId != null && session && (
					<Image
						w={56}
						radius='sm'
						src={apiUrl(`/uploads/${session.id}/files/${coverFileId}/cover`)}
					/>
				)}
				<TextInput
					flex={1}
					label='Album'
					value={first.album}
					onChange={(e) => editGroup(group, { album: e.target.value })}
				/>
				<TagsInput
					flex={1}
					splitChars={[]}
					label='Album Artists'
					value={first.albumArtists}
					onChange={(albumArtists) => editGroup(group, { albumArtists })}
				/>
				{!!images.length && (
					<Select
						label='Cover'
						placeholder="From songs"
						clearable
						data={images.map((f) => ({ value: String(f.id), label: f.name }))}
						value={covers[group] != null ? String(covers[group]) : null}
						onChange={(v) => setCovers((prev) => ({ ...prev, [group]: v ? Number(v) : null }))}
					/>
				)}
			</Group>
			<TagNamesInput
				placeholder='Tags for every song'
				value={groupTags[group] ?? []}
				onChange={(names) => setGroupTags((prev) => ({ ...prev, [group]: names }))}
			/>
			{tracks.map((d) => (
				<Group key={d.fileId} wrap='nowrap' gap='xs'>
					<Checkbox
						checked={d.include}
						onChange={(e) => editDraft(d.fileId, { include: e.target.checked })}
					/>
					<NumberInput
						w={60}
						placeholder='#'
						min={1}
						hideControls
						value={d.trackNo ?? ''}
						onChange={(v) => editDraft(d.fileId, { trackNo: typeof v === 'number' ? v : null })}
					/>
					<TextInput
						flex={2}
						placeholder='Title'
						value={d.title}
						onChange={(e) => editDraft(d.fileId, { title: e.target.value })}
					/>
					<TagsInput
						flex={1}
						splitChars={[]}
						placeholder='Artists'
						value={d.artists}
						onChange={(artists) => editDraft(d.fileId, { artists })}
					/>
				</Group>
			))}
		</Stack>
	);
};
