// The app's first page, asking which server to open. Bundled in the app
import '@mantine/core/styles.css';
import { Button, Center, MantineProvider, Stack, Text, TextInput } from '@mantine/core';
import { useState } from 'react';
import ReactDOM from 'react-dom/client';
import { NativeTheme } from './components/NativeTheme';
import { commands } from './player/bindings';
import { theme } from './theme';

const Setup = () => {
	const [url, setUrl] = useState('');
	const [connecting, setConnecting] = useState(false);
	const [error, setError] = useState('');

	return (
		<Center h='100vh'>
			<Stack
				component='form'
				w={260}
				onSubmit={async (e) => {
					e.preventDefault();
					if (!url.trim()) return;
					setConnecting(true);
					setError('');
					try {
						await commands.setServer(url);
					} catch (e) {
						setError(String(e));
						setConnecting(false);
					}
				}}
			>
				<TextInput
					label='Server'
					placeholder='music.example.com'
					autoFocus
					value={url}
					onChange={(e) => setUrl(e.currentTarget.value)}
				/>
				{error && <Text c='red'>{error}</Text>}
				<Button type='submit' loading={connecting}>
					Connect
				</Button>
			</Stack>
		</Center>
	);
};

ReactDOM.createRoot(document.getElementById('root') as HTMLElement).render(
	<MantineProvider theme={theme}>
		<NativeTheme />
		<Setup />
	</MantineProvider>,
);
