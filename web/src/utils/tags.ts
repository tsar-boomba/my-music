import { mutate } from 'swr';
import { apiSend } from '../api';
import { Tag } from '../types/Tag';

/** Tag names to ids by lowercased name, creating new ones */
export const resolveTags = async (names: string[], existing: Pick<Tag, 'id' | 'name'>[]) => {
	const ids = new Map(existing.map((tag) => [tag.name.toLowerCase(), tag.id]));
	let created = false;
	for (const name of names) {
		if (ids.has(name.toLowerCase())) continue;
		const tag = await apiSend<Tag>('/tags', 'POST', { name });
		ids.set(name.toLowerCase(), tag.id);
		created = true;
	}
	// Known now even if what they're for fails, so trying again doesn't make them twice
	if (created) await mutate('/library');
	return ids;
};
