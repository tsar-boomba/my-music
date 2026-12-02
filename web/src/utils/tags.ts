import { apiSend } from '../api';
import { Tag } from '../types/Tag';

/** Tag names to ids by lowercased name, creating new ones */
export const resolveTags = async (names: string[], existing: Tag[]) => {
	const ids = new Map(existing.map((tag) => [tag.name.toLowerCase(), tag.id]));
	for (const name of names) {
		if (ids.has(name.toLowerCase())) continue;
		const tag = await apiSend<Tag>('/tags', 'POST', { name });
		ids.set(name.toLowerCase(), tag.id);
	}
	return ids;
};
