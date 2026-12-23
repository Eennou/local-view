use std::{
    fs::File,
    io::{self, Write},
    sync::{
        atomic::{AtomicU32, Ordering::Relaxed},
        Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

static LOG: OnceLock<(Mutex<File>, Instant)> = OnceLock::new();

#[derive(Default)]
pub struct Meter {
    blocks: AtomicU32,
    peak: AtomicU32,
}

impl Meter {
    // Audio callbacks never wait for the log file or allocate sample buffers.
    pub fn record(&self, samples: &[f32]) {
        let peak = samples.iter().fold(0.0_f32, |p, s| p.max(s.abs()));
        self.peak.fetch_max(peak.to_bits(), Relaxed);
        self.blocks.fetch_add(1, Relaxed);
    }

    fn read(&self) -> (u32, f32) {
        (
            self.blocks.swap(0, Relaxed),
            f32::from_bits(self.peak.swap(0, Relaxed)),
        )
    }
}

#[derive(Default)]
pub struct Stats {
    pub capture: Meter,
    pub sent: Meter,
    pub decoded: Meter,
    pub output: Meter,
    pub empty: AtomicU32,
    pub decode_errors: AtomicU32,
}

pub static STATS: OnceLock<Stats> = OnceLock::new();

pub fn log(message: std::fmt::Arguments<'_>) {
    if let Some((file, start)) = LOG.get() {
        let _ = writeln!(
            file.lock().unwrap(),
            "{:.3}s {message}",
            start.elapsed().as_secs_f64()
        );
    }
}

pub fn start() -> io::Result<()> {
    let path = std::env::temp_dir().join(format!("local-view-audio-{}.log", std::process::id()));
    let file = File::options().create(true).append(true).open(path)?;
    LOG.set((Mutex::new(file), Instant::now())).unwrap();
    let stats = STATS.get_or_init(Stats::default);
    log(format_args!(
        "Audio diagnostics started; blocks/peak per second (1.0 = full scale)"
    ));
    std::thread::Builder::new().spawn(move || loop {
        std::thread::sleep(Duration::from_secs(1));
        let (c, cp) = stats.capture.read();
        let (s, sp) = stats.sent.read();
        let (d, dp) = stats.decoded.read();
        let (o, op) = stats.output.read();
        let empty = stats.empty.swap(0, Relaxed);
        let errors = stats.decode_errors.swap(0, Relaxed);
        log(format_args!("capture={c}/{cp:.5} sent={s}/{sp:.5} underruns={empty} decoded={d}/{dp:.5} errors={errors} output={o}/{op:.5}"));
    })?;
    Ok(())
}

#[test]
fn distinguishes_silence_from_missing_audio() {
    let meter = Meter::default();
    meter.record(&[0.0; 8]);
    assert_eq!(meter.read(), (1, 0.0));
    assert_eq!(meter.read(), (0, 0.0));
    meter.record(&[-0.75, 0.2]);
    meter.record(&[0.1]);
    assert_eq!(meter.read(), (2, 0.75));
}
