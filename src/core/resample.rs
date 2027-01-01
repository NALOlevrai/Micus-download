//! Converts a source up to the project format (rate with rubato, channels by copying).
//! Only ever converts up: the project format is the best of its sources.

use super::{
    decode,
    instrument::{Note, NoteSrc},
    sys,
    log,
    model::Source,
    session,
    task::TaskCtl,
    err, Error, Result,
};
use std::sync::Arc;
use rubato::{
    audioadapter_buffers::direct::SequentialSlice, Fft, FixedSync, Resampler,
};

/// Frame position `pos` at rate `from` expressed at rate `to` (floor). Monotonic, so touching
/// blocks still touch after scaling.
pub fn scale(pos: u64, from: u32, to: u32) -> u64 {
    if from == to || from == 0 { pos } else { (pos as u128 * to as u128 / from as u128) as u64 }
}

/// Returns `src` at `rate` / `channels` (new source, same info). Length = `scale(len)`. Audio converted before starts again from its original
/// (`Source::origin`), while that can be read: two changes in a row cost the sound no more than one.
pub fn convert(src: &Arc<Source>, rate: u32, channels: u16, ctl: &TaskCtl) -> Result<Source> {
    // A take's notes move to the new rate and it renders again there: nothing to resample.
    if let Some(n) = &src.notes {
        let notes = n.notes.iter().map(|x| Note { start: scale(x.start, src.rate, rate), len: scale(x.start + x.len, src.rate, rate) - scale(x.start, src.rate, rate), bend: x.bend.map_time(|t| scale(t as u64, src.rate, rate) as u32), ..*x }).collect();
        return Ok(Source::note(rate, channels, scale(src.len(), src.rate, rate), src.info.clone(), NoteSrc { notes, moves: n.moves.iter().map(|&(t, e)| (scale(t, src.rate, rate), e)).collect(), sound: n.sound, voice: n.voice.clone(), stand_in: n.stand_in, frozen: n.frozen.clone() }));
    }
    if !src.is_loaded() {
        return err("This audio is still being read from disk: try again in a moment.");
    }
    if let Some(o) = &src.origin {
        let loaded = if o.is_loaded() { Ok(o.clone()) } else { session::load(o, ctl).map(Arc::new) };
        match loaded {
            Ok(first) => {
                let mut out = convert_data(&first, rate, channels, scale(src.len(), src.rate, rate) as usize, ctl)?;
                out.origin = Some(o.clone());
                return Ok(out);
            }
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(e) => log::line(&format!("resample: {e} Converting what was converted before.")),
        }
    }
    let mut out = convert_data(src, rate, channels, scale(src.len(), src.rate, rate) as usize, ctl)?;
    // shortcut: a recording that has no file yet stays in memory twice until the song is opened again.
    out.origin = Some(src.origin.clone().unwrap_or_else(|| if src.on_disk() { Arc::new(src.with_data(Vec::new())) } else { src.clone() }));
    Ok(out)
}

/// The samples of `src` as `target_len` frames at `rate` / `channels`.
fn convert_data(src: &Source, rate: u32, channels: u16, target_len: usize, ctl: &TaskCtl) -> Result<Source> {
    let mut data: Vec<Vec<f32>> = Vec::with_capacity(channels as usize);
    decode::check_fits(decode::estimate_bytes(target_len as u64, channels as u64), sys::free_ram())?;
    let mut resampled: Vec<Vec<f32>> = Vec::new();
    for (c, ch) in src.data.iter().enumerate() {
        ctl.check()?;
        if src.rate == rate {
            let mut same = ch.clone();
            same.resize(target_len, 0.0);
            resampled.push(same);
        } else {
            resampled.push(resample_channel(ch, src.rate, rate, target_len)?);
        }
        ctl.set_progress((c + 1) as f32 / src.data.len() as f32);
    }
    for c in 0..channels as usize {
        data.push(match resampled.get(c) {
            Some(_) => std::mem::take(&mut resampled[c]),
            None if src.channels() == 1 => data[0].clone(),
            None => vec![0.0; target_len],
        });
    }
    Ok(Source::new(rate, data, src.info.clone()))
}

// shortcut: one channel per call, so progress only moves per channel; feed process_into_buffer chunks if 2 h files feel stuck.
pub(crate) fn resample_channel(input: &[f32], from: u32, to: u32, target_len: usize) -> Result<Vec<f32>> {
    let fail = |e: &dyn std::fmt::Display| Error::Msg(format!("Resampling failed: {e}"));
    let mut r = Fft::<f32>::new(from as usize, to as usize, 1024, 1, FixedSync::Input).map_err(|e| fail(&e))?;
    let needed = r.process_all_needed_output_len(input.len());
    let inp = SequentialSlice::new(input, 1, input.len()).map_err(|e| fail(&e))?;
    let mut v = vec![0.0f32; needed];
    let mut outp = SequentialSlice::new_mut(&mut v, 1, needed).map_err(|e| fail(&e))?;
    let (_, n) = r.process_all_into_buffer(&inp, &mut outp, input.len(), None).map_err(|e| fail(&e))?;
    // Speed rounds its rate to a whole number of Hz: the end it misses grows with the length (padded below).
    if n < target_len.saturating_sub(4 + target_len / 4000) {
        return err("Resampling produced too few samples");
    }
    // No shrink_to_fit: it may copy the whole channel to save a few spare frames.
    v.resize(target_len, 0.0);
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::model::SourceInfo;

    /// The second change was made from the result of the first.
    #[test]
    fn a_second_rate_change_starts_from_the_original_even_after_a_restart() {
        use crate::core::{edit::{self, Clip}, model::Project};
        let ctl = TaskCtl::default();
        let clip = |rate: u32, ch: usize| Clip::from_source(Arc::new(Source::new(rate, vec![vec![0.0; 1000]; ch], SourceInfo::default())));
        let d: Vec<f32> = (0..22_050).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 22_050.0).sin() * 0.5).collect();
        let first = Arc::new(Source::new(22_050, vec![d], SourceInfo { codec: "recording".into(), ..Default::default() }));
        let direct = convert(&first, 96_000, 2, &ctl).unwrap();
        let dir = session::tests::dir("origin");
        let p = edit::insert_as_track(&Project::from_source(first.clone()), 0, &clip(48_000, 1), "b", &ctl).unwrap().project;
        let two = |p: &Project| edit::insert_as_track(p, 0, &clip(96_000, 2), "c", &ctl).unwrap().project.tracks[0].blocks[0].source.clone();
        let near = |a: &Source| (a.len(), a.data.len()) == (direct.len(), 2) && a.data.iter().zip(&direct.data).all(|(x, y)| x == y);
        assert!(near(&two(&p)));
        // Saved and opened again: the original is still there.
        session::persist(&p, &dir, &ctl).unwrap();
        session::save(&dir, &Default::default(), &p, std::iter::empty(), std::iter::empty()).unwrap();
        let mut back = session::restore(&dir).unwrap().unwrap().project;
        for s in back.sources() {
            back.replace_source(&Arc::new(session::load(&s, &ctl).unwrap()));
        }
        assert_eq!(back.tracks[0].blocks[0].source.data, p.tracks[0].blocks[0].source.data);
        assert!(near(&two(&back)));
        // The original is lost: the change is made from what there is.
        let o = back.tracks[0].blocks[0].source.origin.clone().unwrap();
        std::fs::remove_file(o.raw.get().unwrap().path()).unwrap();
        assert_eq!(two(&back).len(), direct.len());
        session::clear(&dir);
    }

    #[test]
    fn upsample_and_upmix_keep_content() {
        let d: Vec<f32> = (0..22_050).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 22_050.0).sin() * 0.5).collect();
        let src = Arc::new(Source::new(22_050, vec![d], SourceInfo::default()));
        let out = convert(&src, 48_000, 2, &TaskCtl::default()).unwrap();
        assert_eq!(out.len(), 48_000);
        assert_eq!(out.data.len(), 2);
        assert_eq!(out.data[0], out.data[1]);
        let peak = out.data[0][1000..47_000].iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!((peak - 0.5).abs() < 0.02, "peak {peak}");
        // A 0.5 sine keeps its RMS.
        let rms = (out.data[0][1000..47_000].iter().map(|x| x * x).sum::<f32>() / 46_000.0).sqrt();
        assert!((rms - 0.5 / 2f32.sqrt()).abs() < 0.01);
    }
}
