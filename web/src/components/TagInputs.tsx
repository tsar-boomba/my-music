import { MultiSelect, MultiSelectProps, TagsInput, TagsInputProps } from '@mantine/core';
import { useLibrary } from '../utils/maps';
import { plainTag, Tag } from './Tag';

/** Tags by name, new names become new tags. Shown in their colors */
export const TagNamesInput = (props: Omit<TagsInputProps, 'data' | 'renderPill' | 'renderOption'>) => {
	const { library } = useLibrary();
	const tags = library?.tagsArray ?? [];
	// Matched like resolveTags, ignoring case
	const byName = new Map(tags.map((tag) => [tag.name.toLowerCase(), tag]));
	const find = (name: string) => byName.get(name.toLowerCase()) ?? plainTag(name);

	return (
		<TagsInput
			{...props}
			data={tags.map((tag) => tag.name)}
			renderPill={({ value, onRemove, disabled }) =>
				value != null && <Tag tag={find(value)} size='sm' onRemove={disabled ? undefined : onRemove} />
			}
			renderOption={({ option }) => <Tag tag={find(option.value)} size='sm' />}
		/>
	);
};

/** Existing tags by id. Shown in their colors */
export const TagIdsSelect = (props: Omit<MultiSelectProps, 'data' | 'renderPill' | 'renderOption'>) => {
	const { library } = useLibrary();
	const find = (id: string) => library?.tags.get(Number(id)) ?? plainTag(id);

	return (
		<MultiSelect
			hidePickedOptions
			{...props}
			data={library?.tagsArray.map((tag) => ({ value: String(tag.id), label: tag.name })) ?? []}
			renderPill={({ value, onRemove, disabled }) =>
				value != null && <Tag tag={find(value)} size='sm' onRemove={disabled ? undefined : onRemove} />
			}
			renderOption={({ option }) => <Tag tag={find(option.value)} size='sm' />}
		/>
	);
};
