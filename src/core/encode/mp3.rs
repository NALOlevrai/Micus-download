use super::{fail, EncodeOpts, Encoder};
use crate::core::{err, render::Chunks, task::TaskCtl, Result};
use mp3lame_encoder::{max_required_buffer_size, Bitrate, Builder, DualPcm, FlushGap, MonoPcm};
use std::{
    fs::File,
    io::{BufWriter, Seek, SeekFrom, Write},
};

/// CBR MP3 via LAME, with an Info tag so players can trim the encoder delay (gapless length).
pub struct Mp3;

fn bitrate(kbps: u32) -> Bitrate {
    match super::round_up_kbps(kbps) {
        32 => Bitrate::Kbps32,
        40 => Bitrate::Kbps40,
        48 => Bitrate::Kbps48,
        64 => Bitrate::Kbps64,
        80 => Bitrate::Kbps80,
        96 => Bitrate::Kbps96,
        112 => Bitrate::Kbps112,
        128 => Bitrate::Kbps128,
        160 => Bitrate::Kbps160,
        192 => Bitrate::Kbps192,
        224 => Bitrate::Kbps224,
        256 => Bitrate::Kbps256,
        _ => Bitrate::Kbps320,
    }
}

impl Encoder for Mp3 {
    fn key(&self) -> &'static str {
        "mp3"
    }
    fn name(&self) -> &'static str {
        "MP3"
    }
    fn lossless(&self) -> bool {
        false
    }

    fn encode(&self, chunks: &mut Chunks, opts: &EncodeOpts, file: File, ctl: &TaskCtl) -> Result<()> {
        let channels = chunks.channels();
        if channels > 2 {
            return err("MP3 supports mono and stereo only. Choose FLAC, WAV or OGG for this sound.");
        }
        let mut b = Builder::new().ok_or_else(|| fail("cannot start the MP3 encoder"))?;
        b.set_num_channels(channels as u8).map_err(fail)?;
        b.set_sample_rate(chunks.rate()).map_err(fail)?;
        b.set_brate(bitrate(opts.mp3_kbps)).map_err(fail)?;
        b.set_to_write_vbr_tag(true).map_err(fail)?;
        let mut enc = b.build().map_err(fail)?;
        let mut w = BufWriter::new(file);
        let mut out = Vec::new();
        while let Some(buf) = chunks.next_chunk() {
            ctl.check()?;
            out.clear();
            out.reserve(max_required_buffer_size(buf[0].len()));
            if channels == 1 {
                enc.encode_to_vec(MonoPcm(&buf[0][..]), &mut out)
            } else {
                enc.encode_to_vec(DualPcm { left: &buf[0][..], right: &buf[1][..] }, &mut out)
            }
            .map_err(fail)?;
            w.write_all(&out)?;
            ctl.set_progress(chunks.progress());
        }
        out.clear();
        out.reserve(7200);
        enc.flush_to_vec::<FlushGap>(&mut out).map_err(fail)?;
        w.write_all(&out)?;
        let mut f = w.into_inner().map_err(|e| fail(e.error()))?;
        let mut tag = Vec::with_capacity(enc.lame_tag_size());
        if enc.lame_tag_encode_to_vec(&mut tag).is_some() {
            f.seek(SeekFrom::Start(enc.id3v2_tag_size() as u64))?;
            f.write_all(&tag)?;
        }
        Ok(())
    }
}
