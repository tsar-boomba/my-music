import { showError } from '../../utils/showError';
import { Button, Center, Group, Loader, Stack, TextInput } from '@mantine/core';
import { useLibrary } from '../../utils/maps';
import { Tag } from '../Tag';
import { TbPlus } from 'react-icons/tb';
import { useState } from 'react';
import { useForm } from 'react-hook-form';
import { Tag as TagType } from '../../types/Tag';
import { TagInput } from '../../types/TagInput';
import { apiSend, apiUrl } from '../../api';
import { openModal } from '@mantine/modals';
import { EditTagModal } from './EditTagModal';
import { LoadError } from '../LoadError';

export const Tags = () => {
	const { library, error, mutate } = useLibrary();
	const tags = library?.tags;
	const [creatingSource, setCreatingSource] = useState(false);
	const { register, handleSubmit } = useForm<{
		name: string;
		backgroundColor: string;
		textColor: string;
		borderColor: string;
	}>({
		defaultValues: {
			name: '',
			backgroundColor: '',
			textColor: '',
			borderColor: '',
		},
	});

	if (error) {
		return <LoadError error={error} />;
	}

	if (!tags) {
		return (
			<Center>
				<Loader size='xl' />
			</Center>
		);
	}

	return (
		<Stack align='center'>
			<Button onClick={() => fetch(apiUrl('/albums/populate-covers'), { method: 'POST', credentials: 'include' })}>
				Populate Covers
			</Button>
			<Stack
				component='form'
				onSubmit={handleSubmit(
					async ({ name, backgroundColor, borderColor, textColor }) => {
						const body: TagInput = {
							name,
							backgroundColor: backgroundColor || null,
							borderColor: borderColor || null,
							textColor: textColor || null,
						};
						setCreatingSource(true);

						try {
							await apiSend<TagType>('/tags', 'POST', body);
							await mutate();
						} catch (e) {
							showError(e);
						} finally {
							setCreatingSource(false);
						}
					},
				)}
			>
				<TextInput {...register('name')} label='Name' withAsterisk />
				<TextInput {...register('backgroundColor')} label='Background Color' />
				<Button leftSection={<TbPlus />} type='submit' loading={creatingSource}>
					Add Tag
				</Button>
			</Stack>
			<Group px={8}>
				{Array.from(tags.values()).map((tag) => (
					<div key={tag.id} style={{ cursor: 'pointer' }}>
						<Tag
							tag={tag}
							onClick={() =>
								openModal({
									title: `Update ${tag.name}`,
									children: <EditTagModal tag={tag} mutate={mutate} />,
								})
							}
						/>
					</div>
				))}
			</Group>
		</Stack>
	);
};
