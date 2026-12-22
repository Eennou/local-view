#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
use std::{
    net::{Ipv4Addr, SocketAddrV4},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
mod config;
mod discovery;
static LISTENING: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| format!("Listening on UDP {}", config::STREAM_PORT));
#[cfg(windows)]
#[path = "windows.rs"]
mod platform;
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;
mod receive;
mod send;
mod video;
mod wire;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn destination(ip: Ipv4Addr) -> Result<SocketAddrV4> {
    if !(ip.is_private() || ip.is_loopback() || ip.is_link_local()) {
        return Err("Use a local IPv4 address".into());
    }
    Ok(SocketAddrV4::new(ip, config::STREAM_PORT))
}

fn main() {
    if let Err(e) = platform::run() {
        eprintln!("{e}");
        std::process::exit(1)
    }
}

#[derive(Default)]
struct Frame {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}
type Samples = Arc<Mutex<std::collections::VecDeque<f32>>>;
type Capture = Box<dyn FnMut(&mut Frame, Option<(u32, u32)>, &AtomicBool) -> Result<()>>;
struct Worker {
    updates: Option<std::sync::mpsc::Receiver<&'static str>>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<std::result::Result<(), String>>>,
}
impl Worker {
    fn start(
        addr: SocketAddrV4,
        audio: bool,
        init: impl FnOnce(Option<Samples>) -> Result<Capture> + Send + 'static,
    ) -> Self {
        Self::start_with(addr, audio, video::Codecs::ALL, init)
    }
    fn start_with(
        addr: SocketAddrV4,
        audio: bool,
        codecs: video::Codecs,
        init: impl FnOnce(Option<Samples>) -> Result<Capture> + Send + 'static,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let (notify, updates) = std::sync::mpsc::channel();
        let worker = thread::spawn(move || {
            let samples = audio.then(Samples::default);
            init(samples.clone())
                .and_then(|capture| send::run(addr, samples, capture, &flag, notify, codecs))
                .map_err(|e| e.to_string())
        });
        Self {
            updates: Some(updates),
            stop,
            worker: Some(worker),
        }
    }
    fn status(&self) -> Option<&'static str> {
        self.updates.as_ref()?.try_iter().last()
    }
    fn ended(&mut self) -> Option<String> {
        if !self.worker.as_ref()?.is_finished() {
            return None;
        }
        Some(match self.worker.take()?.join() {
            Ok(Err(e)) => e,
            Ok(Ok(())) => "Stopped".into(),
            Err(_) => "Capture or video processing failed".into(),
        })
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}
#[cfg(test)]
mod tests;
