import { notifications } from '@mantine/notifications';

/** For changes that failed with nowhere else to say so */
export const showError = (e: unknown) => {
	console.error(e);
	notifications.show({ color: 'red', message: e instanceof Error ? e.message : String(e) });
};
