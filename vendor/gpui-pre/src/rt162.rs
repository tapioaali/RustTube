//! Temporary bounded event trace for the #162 matched playback experiment.
use std::{
    io::{BufWriter, Write},
    sync::{OnceLock, atomic::{AtomicU64, Ordering}, mpsc},
    time::{Duration, Instant},
};

struct Event(u64, &'static str, u64, u64, u64);

static TRACE: OnceLock<(Instant, mpsc::SyncSender<Event>)> = OnceLock::new();
static LOST: AtomicU64 = AtomicU64::new(0);

pub fn init() {
    let Some(path) = std::env::var_os("RT162_TRACE") else { return };
    let file = std::fs::File::create(path).expect("create RT162_TRACE");
    let (sender, receiver) = mpsc::sync_channel::<Event>(8192);
    TRACE.set((Instant::now(), sender)).ok().expect("initialize trace once");
    std::thread::spawn(move || {
        let mut writer = BufWriter::with_capacity(64 * 1024, file);
        writeln!(writer, "ns,event,a,b,c").unwrap();
        let period = Duration::from_millis(250);
        let mut flush_at = Instant::now() + period;
        loop {
            if let Ok(Event(ns, event, a, b, c)) =
                receiver.recv_timeout(flush_at.saturating_duration_since(Instant::now()))
            {
                writeln!(writer, "{ns},{event},{a},{b},{c}").unwrap();
            }
            if Instant::now() >= flush_at {
                writeln!(writer, "0,trace_overflow,{},0,0", LOST.load(Ordering::Relaxed)).unwrap();
                writer.flush().unwrap();
                flush_at = Instant::now() + period;
            }
        }
    });
}

pub fn enabled() -> bool {
    TRACE.get().is_some()
}

pub fn record(event: &'static str, a: u64, b: u64, c: u64) {
    if let Some((start, sender)) = TRACE.get() {
        if sender.try_send(Event(start.elapsed().as_nanos() as u64, event, a, b, c)).is_err() {
            LOST.fetch_add(1, Ordering::Relaxed);
        }
    }
}
