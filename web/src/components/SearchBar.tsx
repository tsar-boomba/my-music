import { Combobox, Group, MantineSize, Pill, PillsInput, useCombobox } from '@mantine/core';
import { TbSearch } from 'react-icons/tb';
import { Tag as TagType } from '../types/Tag';
import { Tag } from './Tag';
import { queryWords, textScore } from '../utils/search';

/** Keywords and tags in one box. Tags show while it's focused, narrowed by the word being typed */
export const SearchBar = ({
	query,
	onQuery,
	tagIds,
	onTagIds,
	tags,
	placeholder = 'Search songs, artists, albums and tags',
	size = 'md',
}: {
	query: string;
	onQuery: (query: string) => void;
	tagIds: number[];
	onTagIds: (tagIds: number[]) => void;
	/** The ones to offer */
	tags: TagType[];
	placeholder?: string;
	size?: MantineSize;
}) => {
	const combobox = useCombobox({ onDropdownClose: () => combobox.resetSelectedOption() });
	const selected = tagIds.flatMap((id) => tags.find((t) => t.id === id) ?? []);
	// The word being typed, unless a space says it's done
	const typing = /\s$/.test(query) ? undefined : queryWords(query).at(-1);
	const offered = tags.filter((t) => !tagIds.includes(t.id) && (!typing || textScore([typing], t.name)));

	const pick = (id: string) => {
		onTagIds([...tagIds, Number(id)]);
		// That word was finding the tag
		if (typing) onQuery(query.replace(/\S+$/, '').trimEnd());
	};

	return (
		<Combobox store={combobox} onOptionSubmit={pick}>
			<Combobox.DropdownTarget>
				<PillsInput
					variant='filled'
					size={size}
					leftSection={<TbSearch />}
					onClick={() => combobox.openDropdown()}
				>
					<Pill.Group>
						{selected.map((tag) => (
							<Tag key={tag.id} tag={tag} onRemove={() => onTagIds(tagIds.filter((id) => id !== tag.id))} />
						))}
						<Combobox.EventsTarget>
							<PillsInput.Field
								value={query}
								placeholder={selected.length ? undefined : placeholder}
								onFocus={() => combobox.openDropdown()}
								onBlur={() => combobox.closeDropdown()}
								onChange={(e) => {
									onQuery(e.currentTarget.value);
									combobox.openDropdown();
									combobox.resetSelectedOption();
								}}
								onKeyDown={(e) => {
									if (e.key === 'Backspace' && !query && tagIds.length) onTagIds(tagIds.slice(0, -1));
								}}
							/>
						</Combobox.EventsTarget>
					</Pill.Group>
				</PillsInput>
			</Combobox.DropdownTarget>
			<Combobox.Dropdown hidden={!offered.length}>
				<Combobox.Options>
					<Group gap={4} p={4}>
						{offered.map((tag) => (
							<Combobox.Option key={tag.id} value={String(tag.id)} p={4}>
								<Tag tag={tag} />
							</Combobox.Option>
						))}
					</Group>
				</Combobox.Options>
			</Combobox.Dropdown>
		</Combobox>
	);
};
