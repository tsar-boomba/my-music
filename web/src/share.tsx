// What a shared link opens, for people without an account. Its own page, so it
// loads none of the library
import '@mantine/core/styles.css';
import { MantineProvider } from '@mantine/core';
import ReactDOM from 'react-dom/client';
import { Shared } from './pages/Shared';
import { theme } from './theme';

ReactDOM.createRoot(document.getElementById('root') as HTMLElement).render(
	<MantineProvider theme={theme} defaultColorScheme='auto'>
		<Shared />
	</MantineProvider>,
);
