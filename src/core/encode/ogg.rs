use super::{fail, EncodeOpts, Encoder};
use crate::core::{render::Chunks, task::TaskCtl, Result};
use std::{
    fs::File,
    io::{BufWriter, Write},
    num::{NonZeroU32, NonZeroU8},
};
use vorbis_rs::{VorbisBitrateManagementStrategy, VorbisEncoderBuilder};

/// Ogg Vorbis, quality 6.
pub struct Ogg;

impl Encoder for Ogg {
    fn key(&self) -> &'static str {
        "ogg"
    }
    fn name(&self) -> &'static str {
        "OGG"
    }
    fn lossless(&self) -> bool {
        false
    }

    fn encode(&self, chunks: &mut Chunks, _opts: &EncodeOpts, file: File, ctl: &TaskCtl) -> Result<()> {
        let rate = NonZeroU32::new(chunks.rate()).ok_or_else(|| fail("no sample rate"))?;
        let channels = u8::try_from(chunks.channels()).ok().and_then(NonZeroU8::new).ok_or_else(|| fail("unsupported channel count"))?;
        let mut b = VorbisEncoderBuilder::new(rate, channels, BufWriter::new(file)).map_err(fail)?;
        b.bitrate_management_strategy(VorbisBitrateManagementStrategy::QualityVbr { target_quality: 0.6 });
        let mut enc = b.build().map_err(fail)?;
        while let Some(buf) = chunks.next_chunk() {
            ctl.check()?;
            enc.encode_audio_block(buf).map_err(fail)?;
            ctl.set_progress(chunks.progress());
        }
        enc.finish().map_err(fail)?.flush()?;
        Ok(())
    }
}
