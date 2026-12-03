import { Group, Stack, Text, Title } from '@mantine/core';
import { ReactNode } from 'react';

/** A page's title, what's under it, and its buttons */
export const PageHeader = ({
	title,
	subtitle,
	art,
	children,
}: {
	title: ReactNode;
	subtitle?: ReactNode;
	/** Beside the title, under it on phones */
	art?: ReactNode;
	children?: ReactNode;
}) => (
	<Group align='end' gap='lg' wrap='wrap'>
		{art}
		<Stack gap={6} flex='1 1 240px' miw={0}>
			<Title order={2} lh={1.15}>
				{title}
			</Title>
			{subtitle && (
				<Text c='dimmed' size='sm' component='div'>
					{subtitle}
				</Text>
			)}
			{children && (
				<Group gap='xs' mt={6}>
					{children}
				</Group>
			)}
		</Stack>
	</Group>
);
