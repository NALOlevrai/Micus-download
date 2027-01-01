use super::{fail, to_int, EncodeOpts, Encoder};
use crate::core::{err, render::Chunks, task::TaskCtl, Result};
use std::{fs::File, io::BufWriter};

/// 16-bit PCM, 24-bit if a source is 24-bit. WAV files cannot exceed 4 GB.
pub struct Wav;

impl Encoder for Wav {
    fn key(&self) -> &'static str {
        "wav"
    }
    fn name(&self) -> &'static str {
        "WAV"
    }
    fn lossless(&self) -> bool {
        true
    }

    fn encode(&self, chunks: &mut Chunks, opts: &EncodeOpts, file: File, ctl: &TaskCtl) -> Result<()> {
        let bits: u16 = if opts.bit_depth >= 24 { 24 } else { 16 };
        let channels = chunks.channels();
        let bytes = chunks.total() * channels as u64 * (bits / 8) as u64 + 44;
        if bytes > u32::MAX as u64 {
            return err(format!(
                "WAV files are limited to 4 GB and this export needs {:.1} GB. Choose FLAC instead.",
                bytes as f64 / 1e9
            ));
        }
        let spec = hound::WavSpec { channels: channels as u16, sample_rate: chunks.rate(), bits_per_sample: bits, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::new(BufWriter::new(file), spec).map_err(fail)?;
        while let Some(buf) = chunks.next_chunk() {
            ctl.check()?;
            let n = buf[0].len();
            if bits == 16 {
                let mut sw = w.get_i16_writer((n * channels) as u32);
                for i in 0..n {
                    for ch in buf {
                        sw.write_sample(to_int(ch[i], 16) as i16);
                    }
                }
                sw.flush().map_err(fail)?;
            } else {
                for i in 0..n {
                    for ch in buf {
                        w.write_sample(to_int(ch[i], 24)).map_err(fail)?;
                    }
                }
            }
            ctl.set_progress(chunks.progress());
        }
        w.finalize().map_err(fail)
    }
}
