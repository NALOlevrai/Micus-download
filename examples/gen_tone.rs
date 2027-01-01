//! Dev helper (not shipped): writes a test WAV for perf checks.
//! `cargo run --release --example gen_tone -- <out.wav> <seconds> [rate] [channels] [pauses]`
//! `pauses`: the last second of every 4 s is silent (for Find silences).

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 {
        eprintln!("usage: gen_tone <out.wav> <seconds> [rate=48000] [channels=2]");
        std::process::exit(2);
    }
    let secs: f64 = a[2].parse().expect("seconds");
    let rate: u32 = a.get(3).map_or(48_000, |s| s.parse().expect("rate"));
    let channels: u16 = a.get(4).map_or(2, |s| s.parse().expect("channels"));
    let spec = hound::WavSpec { channels, sample_rate: rate, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let mut w = hound::WavWriter::create(&a[1], spec).expect("create");
    let n = (secs * rate as f64) as u64;
    let mut sw = w.get_i16_writer((n * channels as u64) as u32);
    for i in 0..n {
        // 440 Hz with a slow level swell, so normalize has work to do.
        let t = i as f64 / rate as f64;
        let silent = a.get(5).is_some_and(|p| p == "pauses") && t % 4.0 >= 3.0;
        let v = if silent { 0.0 } else { (t * 440.0 * std::f64::consts::TAU).sin() * (0.2 + 0.2 * (t * 0.01).sin().abs()) };
        for c in 0..channels {
            sw.write_sample((v * if c == 0 { 32767.0 } else { 16000.0 }) as i16);
        }
    }
    sw.flush().expect("write");
    w.finalize().expect("finalize");
}
