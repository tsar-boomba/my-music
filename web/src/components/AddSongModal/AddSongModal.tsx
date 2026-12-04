import { Center, Loader, Stepper } from '@mantine/core';
import { useAuth } from '../../utils/useAuth';
import { useAddSongs } from './useAddSongs';
import { UploadStep } from './UploadStep';
import { ReviewStep } from './ReviewStep';

/** `resumeId` opens an upload already on the server, e.g. from a notification */
export const AddSongModal = ({ resumeId }: { resumeId?: number }) => {
	const { user } = useAuth({ admin: true });
	const add = useAddSongs(!!user?.admin, resumeId);

	if (!user) {
		return (
			<Center>
				<Loader size='xl' />
			</Center>
		);
	}

	return (
		<Stepper active={add.active} onStepClick={() => { }}>
			<Stepper.Step label='Upload Files'>
				<UploadStep add={add} />
			</Stepper.Step>
			<Stepper.Step label='Edit Metadata'>
				<ReviewStep add={add} />
			</Stepper.Step>
			<Stepper.Completed>Completed!</Stepper.Completed>
		</Stepper>
	);
};
