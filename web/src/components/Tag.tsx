import { MantineSize, Pill } from '@mantine/core';
import { Tag as TagType } from '../types/Tag';

export type TagLike = Pick<
	TagType,
	'name' | 'backgroundColor' | 'textColor' | 'borderColor'
>;

export const plainTag = (name: string): TagLike => ({
	name,
	backgroundColor: null,
	textColor: null,
	borderColor: null,
});

export const Tag = ({
	tag,
	size,
	onRemove,
	onClick,
	selected,
}: {
	tag: TagLike;
	size?: MantineSize;
	onRemove?: () => void;
	onClick?: () => void;
	/** Ringed, e.g. a filter that's on */
	selected?: boolean;
}) => {
	return (
		<Pill
			size={size}
			styles={{
				label: {
					height: 'auto',
				},
			}}
			bg={tag.backgroundColor ?? undefined}
			c={tag.textColor ?? undefined}
			style={{
				textTransform: 'uppercase',
				border: tag.borderColor ? `1px solid ${tag.borderColor}` : '1px solid var(--mantine-color-gray-8)',
				cursor: onClick ? 'pointer' : undefined,
				outline: selected ? '2px solid var(--mantine-primary-color-filled)' : undefined,
				outlineOffset: 2,
			}}
			withRemoveButton={!!onRemove}
			onRemove={onRemove}
			onClick={onClick}
			fw={1000}
		>
			{tag.name}
		</Pill>
	);
};
