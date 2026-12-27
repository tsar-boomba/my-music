import { showError } from '../../utils/showError';
import { KeyedMutator } from 'swr';
import { Tag as TagType } from '../../types/Tag';
import { TagInput } from '../../types/TagInput';
import { useForm } from 'react-hook-form';
import { Button, Group, Stack, Text, TextInput } from '@mantine/core';
import { closeAllModals, modals } from '@mantine/modals';
import { useState } from 'react';
import { apiSend } from '../../api';
import { Tag } from '../Tag';

type Form = { name: string; backgroundColor: string; borderColor: string; textColor: string };

export const EditTagModal = ({
	tag,
	mutate,
}: {
	tag: TagType;
	mutate: KeyedMutator<any>;
}) => {
	const { register, handleSubmit, watch } = useForm<Form>({
		defaultValues: {
			name: tag.name,
			backgroundColor: tag.backgroundColor ?? '',
			borderColor: tag.borderColor ?? '',
			textColor: tag.textColor ?? '',
		},
	});
	const values = watch();
	const [updating, setUpdating] = useState(false);

	const run = async (action: () => Promise<unknown>) => {
		setUpdating(true);
		try {
			await action();
			await mutate();
			closeAllModals();
		} catch (e) {
			showError(e);
		} finally {
			setUpdating(false);
		}
	};

	return (
		<Stack
			component='form'
			onSubmit={handleSubmit(({ name, backgroundColor, borderColor, textColor }) => {
				// Empty clears the color
				const body: TagInput = {
					name,
					backgroundColor: backgroundColor || null,
					borderColor: borderColor || null,
					textColor: textColor || null,
				};
				return run(() => apiSend(`/tags/${tag.id}`, 'PATCH', body));
			})}
		>
			<TextInput {...register('name')} label='Name' />
			<TextInput {...register('backgroundColor')} label='Background' />
			<TextInput {...register('borderColor')} label='Border' />
			<TextInput {...register('textColor')} label='Text' />
			<div style={{ alignSelf: 'center' }}>
				<Tag
					tag={{
						...tag,
						name: values.name,
						backgroundColor: values.backgroundColor || null,
						borderColor: values.borderColor || null,
						textColor: values.textColor || null,
					}}
				/>
			</div>
			<Group grow>
				<Button
					color='red'
					variant='light'
					loading={updating}
					onClick={() =>
						modals.openConfirmModal({
							title: `Delete ${tag.name}`,
							centered: true,
							children: <Text size='sm'>It comes off every song that has it.</Text>,
							labels: { confirm: 'Delete', cancel: 'Cancel' },
							confirmProps: { color: 'red' },
							onConfirm: () => run(() => apiSend(`/tags/${tag.id}`, 'DELETE')),
						})
					}
				>
					Delete
				</Button>
				<Button type='submit' loading={updating}>
					Update
				</Button>
			</Group>
		</Stack>
	);
};
