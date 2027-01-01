use super::{fail, to_int, EncodeOpts, Encoder};
use crate::core::{err, render::Chunks, task::TaskCtl, Result};
use flacenc::{
    bitsink::ByteSink,
    component::{BitRepr, Frame, Stream},
    error::Verify,
    source::{Fill, FrameBuf},
};
use std::{
    fs::File,
    io::{BufWriter, Seek, SeekFrom, Write},
    ops::Range,
    sync::{mpsc, Arc},
};

/// FLAC via flacenc (pure Rust) with its default settings (comparable to `flac -5`), highest
/// source bit depth (16 otherwise). Frames are written as they are encoded (several threads),
/// then the header is rewritten with the totals, so memory stays flat on 2 h files.
pub struct Flac;

/// The highest rate flacenc takes.
pub const MAX_RATE: u32 = 96_000;
/// Frames encoded per batch (one batch is spread over the worker threads).
const BATCH_BLOCKS: usize = 64;

impl Encoder for Flac {
    fn key(&self) -> &'static str {
        "flac"
    }
    fn name(&self) -> &'static str {
        "FLAC"
    }
    fn lossless(&self) -> bool {
        true
    }

    fn encode(&self, chunks: &mut Chunks, opts: &EncodeOpts, file: File, ctl: &TaskCtl) -> Result<()> {
        if chunks.rate() > MAX_RATE {
            return err("FLAC goes up to 96 kHz here. Choose WAV for this sound.");
        }
        let bits: u16 = if opts.bit_depth >= 24 { 24 } else { 16 };
        let channels = chunks.channels();
        let cfg = flacenc::config::Encoder::default().into_verified().map_err(|(_, e)| fail(e))?;
        let bs = cfg.block_size;
        let mut stream = Stream::new(chunks.rate() as usize, channels, bits as usize).map_err(fail)?;
        let mut w = BufWriter::new(file);
        w.write_all(&header(&stream)?)?;
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
        let info = stream.stream_info().clone();
        let block = bs * channels;
        // Workers live for the whole export: spawning threads per batch leaked memory in the GUI
        // process (~70 kB per thread, likely the OpenGL driver's per-thread data).
        std::thread::scope(|s| -> Result<()> {
            let mut workers = Vec::with_capacity(threads);
            for _ in 0..threads {
                let (jobs, job_rx) = mpsc::channel::<(Arc<Vec<i32>>, Range<usize>, usize)>();
                let (done_tx, done) = mpsc::channel::<Result<Vec<Frame>>>();
                let (cfg, info) = (&cfg, &info);
                s.spawn(move || {
                    let mut fb = FrameBuf::with_size(channels, bs).map_err(fail);
                    for (ints, blocks, first) in job_rx {
                        let r = fb.as_mut().map_err(|e| e.clone()).and_then(|fb| {
                            let mut out = Vec::with_capacity(blocks.len());
                            for (k, b) in blocks.enumerate() {
                                fb.fill_interleaved(&ints[b * block..((b + 1) * block).min(ints.len())]).map_err(fail)?;
                                out.push(flacenc::encode_fixed_size_frame(cfg, fb, first + k, info).map_err(fail)?);
                            }
                            Ok(out)
                        });
                        if done_tx.send(r).is_err() {
                            break;
                        }
                    }
                });
                workers.push((jobs, done));
            }
            let crashed = || fail("encoder thread crashed");
            let mut frame_no = 0;
            loop {
                // Gather up to one batch of interleaved integer samples.
                let mut ints: Vec<i32> = Vec::with_capacity(block * BATCH_BLOCKS);
                while ints.len() < block * BATCH_BLOCKS {
                    let Some(buf) = chunks.next_chunk() else { break };
                    for i in 0..buf[0].len() {
                        for ch in buf {
                            ints.push(to_int(ch[i], bits));
                        }
                    }
                }
                if ints.is_empty() {
                    return Ok(());
                }
                ctl.check()?;
                let n = ints.len().div_ceil(block);
                let per = n.div_ceil(threads);
                let ints = Arc::new(ints);
                let mut used = 0;
                for (t, (jobs, _)) in workers.iter().enumerate() {
                    let blocks = (t * per).min(n)..((t + 1) * per).min(n);
                    if blocks.is_empty() {
                        break;
                    }
                    jobs.send((ints.clone(), blocks.clone(), frame_no + blocks.start)).map_err(|_| crashed())?;
                    used += 1;
                }
                for (_, done) in &workers[..used] {
                    let frames = done.recv().map_err(|_| crashed())??;
                    frame_no += frames.len();
                    for f in &frames {
                        stream.stream_info_mut().update_frame_info(f);
                        let mut sink = ByteSink::new();
                        f.write(&mut sink).map_err(fail)?;
                        w.write_all(sink.as_slice())?;
                    }
                }
                ctl.set_progress(chunks.progress());
            }
        })?;
        // A fixed-block-size stream declares min = max block size, like the reference encoder
        // (the short last block is not counted); decoders reject the stream otherwise.
        stream.stream_info_mut().set_block_sizes(bs, bs).map_err(fail)?;
        // Same size as the placeholder: totals and frame sizes are now known.
        let mut f = w.into_inner().map_err(|e| fail(e.error()))?;
        f.seek(SeekFrom::Start(0))?;
        f.write_all(&header(&stream)?)?;
        Ok(())
    }
}

/// "fLaC" + STREAMINFO for a stream without frames.
fn header(stream: &Stream) -> Result<Vec<u8>> {
    let mut sink = ByteSink::new();
    stream.write(&mut sink).map_err(fail)?;
    Ok(sink.as_slice().to_vec())
}
