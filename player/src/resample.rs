//! Decoded audio to the output's rate, exactly as long as it was. The
//! resampler's delay is cut from the start and its tail flushed at the end,
//! so songs at another rate still meet with no gap

use moq_radio::{
    resample::{Frame, stereo},
    symphonia::core::audio::AudioBuffer,
};
use rubato::{
    Fft, FixedSync, Indexing, Resampler as _, audioadapter_buffers::direct::SequentialSliceOfSlices,
};

/// Song frames per resampled chunk
const CHUNK: usize = 512;

pub struct Resampler {
    fft: Fft<f32>,
    pub input_rate: u32,
    output_rate: u32,
    /// Song frames not yet resampled
    pending: [Vec<f32>; 2],
    /// Room for one chunk out
    out: [Vec<f32>; 2],
    /// Output frames still to drop, the resampler's delay
    skip: usize,
    /// Song frames taken in, frames given out
    fed: u64,
    given: u64,
}

impl Resampler {
    pub fn new(input_rate: u32, output_rate: u32) -> Result<Self, String> {
        let fft = Fft::new(
            input_rate as usize,
            output_rate as usize,
            CHUNK,
            2,
            FixedSync::Input,
        )
        .map_err(|e| e.to_string())?;
        let max = fft.output_frames_max();
        Ok(Self {
            skip: fft.output_delay(),
            fft,
            input_rate,
            output_rate,
            pending: [Vec::new(), Vec::new()],
            out: [vec![0.0; max], vec![0.0; max]],
            fed: 0,
            given: 0,
        })
    }

    /// Resamples whole chunks of `audio`, the rest waits for more
    pub fn process(
        &mut self,
        audio: &AudioBuffer<f32>,
        output: &mut Vec<Frame>,
    ) -> Result<(), String> {
        let (left, right) = stereo(audio).map_err(|e| e.to_string())?;
        self.pending[0].extend_from_slice(left);
        self.pending[1].extend_from_slice(right);
        self.fed += left.len() as u64;
        let mut used = 0;
        while self.pending[0].len() - used >= self.fft.input_frames_next() {
            let need = self.fft.input_frames_next();
            used += self.chunk(used, need, None, output)?;
        }
        for plane in &mut self.pending {
            plane.drain(..used);
        }
        Ok(())
    }

    /// The end of the song: what's left, then the resampler's tail
    pub fn finish(&mut self, output: &mut Vec<Frame>) -> Result<(), String> {
        let expected = (self.fed * u64::from(self.output_rate) + u64::from(self.input_rate) / 2)
            / u64::from(self.input_rate);
        let start = output.len();
        // Silence goes in after the last frames until they're all out
        while self.given < expected {
            let left = self.pending[0].len();
            let given = self.given;
            self.chunk(0, left, Some(left), output)?;
            for plane in &mut self.pending {
                plane.clear();
            }
            if self.given == given && self.skip == 0 {
                break;
            }
        }
        let over = (self.given.saturating_sub(expected) as usize).min(output.len() - start);
        output.truncate(output.len() - over);
        self.given -= over as u64;
        Ok(())
    }

    /// One chunk from `pending[from..from + len]`, `partial` if it's short.
    /// Song frames used
    fn chunk(
        &mut self,
        from: usize,
        len: usize,
        partial: Option<usize>,
        output: &mut Vec<Frame>,
    ) -> Result<usize, String> {
        let planes = [
            &self.pending[0][from..from + len],
            &self.pending[1][from..from + len],
        ];
        let input = SequentialSliceOfSlices::new(&planes, 2, len).map_err(|e| e.to_string())?;
        let [out_left, out_right] = &mut self.out;
        let max = out_left.len();
        let mut out_planes = [out_left.as_mut_slice(), out_right.as_mut_slice()];
        let mut out =
            SequentialSliceOfSlices::new_mut(&mut out_planes, 2, max).map_err(|e| e.to_string())?;
        let indexing = partial.map(|len| Indexing::new().partial_len(len));
        let (read, written) = self
            .fft
            .process_into_buffer(&input, &mut out, indexing.as_ref())
            .map_err(|e| e.to_string())?;
        let skip = self.skip.min(written);
        self.skip -= skip;
        output.extend(
            self.out[0][skip..written]
                .iter()
                .zip(&self.out[1][skip..written])
                .map(|(&l, &r)| [l, r]),
        );
        self.given += (written - skip) as u64;
        Ok(read.min(len))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moq_radio::symphonia::core::audio::{AudioSpec, Channels, Position};

    /// A 440 Hz sine, picking up at `from` frames in
    fn sine(rate: u32, from: usize, frames: usize) -> AudioBuffer<f32> {
        let positions = Position::FRONT_LEFT | Position::FRONT_RIGHT;
        let spec = AudioSpec::new(rate, Channels::Positioned(positions));
        let mut audio = AudioBuffer::<f32>::new(spec, frames);
        audio
            .render_with(None, |i, planes| {
                let t = (from + i) as f32 / rate as f32;
                let sample = (t * 440.0 * std::f32::consts::TAU).sin();
                for plane in planes.iter_mut() {
                    plane[i] = sample;
                }
                Ok(())
            })
            .unwrap();
        audio
    }

    #[test]
    fn as_long_as_it_was_and_starts_on_time() {
        let mut resampler = Resampler::new(44_100, 48_000).unwrap();
        let mut out = Vec::new();
        // Packets of odd sizes, a second's worth
        for n in 0..39 {
            resampler
                .process(&sine(44_100, n * 1131, 1131), &mut out)
                .unwrap();
        }
        resampler.finish(&mut out).unwrap();
        let expected = (39 * 1131 * 48_000 + 22_050) / 44_100;
        assert_eq!(out.len(), expected);
        // Nothing shifted: it's the same sine at the new rate, start to end
        let at = |k: usize| (k as f32 / 48_000.0 * 440.0 * std::f32::consts::TAU).sin();
        for k in (100..expected - 200).step_by(7) {
            assert!(
                (out[k][0] - at(k)).abs() < 0.02,
                "frame {k}: {} vs {}",
                out[k][0],
                at(k)
            );
        }
    }
}
