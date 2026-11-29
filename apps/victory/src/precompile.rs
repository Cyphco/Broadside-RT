//! `victory precompile`: before a start, the title's shaders translated into
//! the shader cache and the host pipelines earlier runs made built, under the
//! settings a start with the same options runs with (some of them are in the
//! cache's key: translated under others, an entry is one the game never
//! looks up). Nothing of the title runs.
//!
//! The shaders go in two passes: everything is found first (the files, then
//! the book of earlier runs), so the total is known before the first
//! translation; then every core translates from one list, with a progress
//! line (`victory shaders` and `victory preload` take the same path).

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use anyhow::Result;
#[cfg(windows)]
use anyhow::Context;

#[cfg(windows)]
use crate::{play, warm};
use crate::shader::{MAX_FILE, sources};

/// How much of a file the quick look reads to find the shader file's magic.
const HEAD: usize = 1 << 20;
/// How often the progress line is redrawn (and a sample of the rate taken).
const TICK: Duration = Duration::from_millis(500);
/// Without a console (output into a file or a pipe), one line this often.
const PLAIN_EVERY: Duration = Duration::from_secs(5);
/// The width a console line may take without wrapping in an 80-column window.
const WIDTH: usize = 79;
/// The span the shader rate (and with it the ETA) is measured over.
const SHADER_WINDOW: f64 = 10.0;
/// The ETA is shown once the rate has been measured over this long.
const SETTLED: f64 = 2.0;

/// This process at idle priority, as `warm`'s children are: a precompile
/// takes every core and the PC stays usable. The processes it starts
/// inherit the class.
#[cfg(windows)]
pub(crate) fn low_priority() {
    // (kernel32 itself: windows-sys is no dependency of this program, and one
    // more would change Cargo.lock, which is in every shader cache key.)
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn SetPriorityClass(process: *mut std::ffi::c_void, class: u32) -> i32;
    }
    const IDLE_PRIORITY_CLASS: u32 = 0x40;
    // SAFETY: this process's own pseudo handle, which is not closed.
    let lowered = unsafe { SetPriorityClass(GetCurrentProcess(), IDLE_PRIORITY_CLASS) } != 0;
    if !lowered {
        println!("(Windows kept this process at its priority: the precompile runs at that one.)");
    }
}

/// Set by Ctrl+C (or Ctrl+Break) once `watch_for_stop` is on: no new work
/// is taken, what is under way ends, and the summary is said.
static STOP: AtomicBool = AtomicBool::new(false);
/// Whether Ctrl+C is this program's to handle right now; off, it ends the
/// process as it always did.
#[cfg(windows)]
static CATCH: AtomicBool = AtomicBool::new(false);

/// Whether a stop was asked for.
pub(crate) fn stopped() -> bool {
    STOP.load(Ordering::Relaxed)
}

/// From now on Ctrl+C and Ctrl+Break ask for a stop instead of ending the
/// process. A closed window, a log-off or a shutdown still end it at once:
/// that is safe, since a cache entry is written to a file of its own and
/// renamed into place, never left half written under its name.
#[cfg(windows)]
pub(crate) fn watch_for_stop() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetConsoleCtrlHandler(handler: Option<unsafe extern "system" fn(u32) -> i32>, add: i32) -> i32;
    }
    const CTRL_C_EVENT: u32 = 0;
    const CTRL_BREAK_EVENT: u32 = 1;
    /// Called by Windows on a thread of its own for every console event.
    unsafe extern "system" fn handler(event: u32) -> i32 {
        // only the two keys, and only while a stop is ours to make
        if (event == CTRL_C_EVENT || event == CTRL_BREAK_EVENT) && CATCH.load(Ordering::Relaxed) {
            STOP.store(true, Ordering::Relaxed);
            return 1;
        }
        // anything else goes on to the next handler (in the end Windows' own)
        0
    }
    // once per process: a second handler would only be called second
    static ADDED: OnceLock<bool> = OnceLock::new();
    let added = *ADDED.get_or_init(|| {
        // SAFETY: `handler` is a plain function that lives as long as the
        // process and touches nothing but two atomics.
        unsafe { SetConsoleCtrlHandler(Some(handler), 1) != 0 }
    });
    if !added {
        println!("(Ctrl+C could not be taken over: it ends this window at once, which loses nothing.)");
    }
    CATCH.store(true, Ordering::Relaxed);
}

/// What a stopped precompile says on its way out, and the status (3) that
/// tells a caller it did not run to its end.
#[cfg(windows)]
pub(crate) fn exit_stopped() -> ! {
    println!("Stopped. What is done is kept: run it again to go on.");
    let _ = std::io::stdout().flush();
    std::process::exit(3)
}

/// The name every process that writes the cache holds for as long as it
/// lives: a run (`run::run`) and a precompile. In the session's own
/// namespace, so two people signed in to one PC do not see each other's.
#[cfg(windows)]
const IN_USE: &str = "Local\\victory-cache-in-use";
/// The status a precompile ends with when the game (or another precompile)
/// is using the cache: nothing was done, nothing is lost.
#[cfg(windows)]
const IN_USE_STATUS: i32 = 4;

/// This process holds [`IN_USE`] until it ends; `false` when another one
/// already held it. The handle is never closed: Windows lets go of it with
/// the process, a crash included, so no stale lock is ever left behind.
#[cfg(windows)]
pub(crate) fn hold_cache() -> bool {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateMutexW(attributes: *const std::ffi::c_void, owned: i32, name: *const u16) -> *mut std::ffi::c_void;
        fn GetLastError() -> u32;
    }
    const ERROR_ALREADY_EXISTS: u32 = 183;
    let name: Vec<u16> = IN_USE.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: a null-ended name that outlives the call; no attributes.
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    if handle.is_null() {
        // No mutex could be made at all (out of handles): nothing tells a
        // running game apart then, and refusing would refuse for good.
        return true;
    }
    // (read at once: the next call into Windows may set it again)
    // SAFETY: no arguments; this thread's last error.
    unsafe { GetLastError() != ERROR_ALREADY_EXISTS }
}

/// The shader cache opened as a run opens it (`run::run`), once; the
/// `pipelines` folder beside it, where the book of earlier runs is.
/// While the game or another precompile is using the cache, this one ends
/// before it touches anything: opening the book cuts a torn end off, and
/// would cut the record a running game is writing.
fn open() -> Result<PathBuf> {
    open_with(true)
}

/// [`open`], where `keep` off leaves the shader cache unopened: a
/// translation then keeps nothing (`victory bench translate`). The folder
/// of the book is named the same either way.
fn open_with(keep: bool) -> Result<PathBuf> {
    static OPENED: OnceLock<PathBuf> = OnceLock::new();
    if let Some(dir) = OPENED.get() {
        return Ok(dir.clone());
    }
    #[cfg(windows)]
    if !hold_cache() {
        println!("The game (or another precompile) is using the shader cache: close it, then precompile again.");
        let _ = std::io::stdout().flush();
        std::process::exit(IN_USE_STATUS);
    }
    let cfg = victory_core::Config::load()?;
    let shaders = cfg.cache_subdir("shaders")?;
    if keep {
        victory_hle::modules::d3d12x::use_shader_cache(shaders.clone());
    }
    let pipelines = shaders.with_file_name("pipelines");
    Ok(OPENED.get_or_init(|| pipelines).clone())
}

/// `n` with a comma between each three digits: `14,044`.
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (at, c) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Seconds as `m:ss`, or `h:mm:ss` from an hour on (at most `99:59:59`).
fn clock(seconds: f64) -> String {
    // (NaN and below zero are 0:00; past 99 hours the clock stops.)
    let s = if seconds.is_finite() { seconds.clamp(0.0, 359_999.0) as u64 } else { 0 };
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// The time the rest takes at the rate between the oldest and the newest of
/// `samples` (seconds, weight done so far), out of `total`. `None` until the
/// samples span `SETTLED` seconds, and while nothing was done in them.
fn eta(samples: &[(f64, u64)], total: u64) -> Option<f64> {
    let (&(t0, w0), &(t1, w1)) = (samples.first()?, samples.last()?);
    let span = t1 - t0;
    // too short a span gives a rate that swings with every shader
    if !span.is_finite() || span < SETTLED || w1 <= w0 {
        return None;
    }
    let rate = (w1 - w0) as f64 / span;
    Some(total.saturating_sub(w1) as f64 / rate)
}

/// One progress line, ASCII and at most `WIDTH` columns:
/// `Shaders     9,120 / 14,044   64.9%   310/s   elapsed 0:29   ETA 0:16`.
fn line(what: &str, done: usize, total: usize, rate: Option<f64>, elapsed: f64, eta: Option<f64>) -> String {
    let total_text = grouped(total as u64);
    // the count is as wide as the total, so the line does not move while it grows
    let done_text = grouped(done as u64);
    let percent = if total == 0 { 100.0 } else { done as f64 * 100.0 / total as f64 };
    let rate = rate.filter(|r| r.is_finite() && *r >= 0.0).map_or_else(|| "--".to_owned(), |r| grouped(r.round() as u64));
    let eta = eta.filter(|e| e.is_finite()).map_or_else(|| "--:--".to_owned(), clock);
    let mut out = format!(
        "{what:<9} {done_text:>width$} / {total_text}  {percent:>5.1}%  {rate:>5}/s  elapsed {}  ETA {eta}",
        clock(elapsed),
        width = total_text.len()
    );
    // (only numbers far past any real count reach this)
    out.truncate(WIDTH);
    out
}

/// Runs `work` while a thread says `status()` every `TICK`: in a console the
/// one line is rewritten in place; into a file or a pipe (scripts keep these
/// lines in a log), a plain line every `PLAIN_EVERY`. The last state is said
/// once more when `work` is done, ending the line.
fn ticker<R>(mut status: impl FnMut() -> String + Send, work: impl FnOnce() -> R) -> R {
    let console = std::io::stdout().is_terminal();
    let (done, over) = mpsc::channel::<()>();
    std::thread::scope(|s| {
        s.spawn(move || {
            let mut said = Instant::now();
            loop {
                // the sender is dropped when `work` returns (or unwinds)
                let finished = !matches!(over.recv_timeout(TICK), Err(mpsc::RecvTimeoutError::Timeout));
                let text = status();
                let mut out = std::io::stdout().lock();
                if finished {
                    if console {
                        let _ = writeln!(out, "\r{text:<WIDTH$}");
                    } else {
                        let _ = writeln!(out, "{text}");
                    }
                    let _ = out.flush();
                    return;
                }
                if console {
                    let _ = write!(out, "\r{text:<WIDTH$}");
                    let _ = out.flush();
                } else if said.elapsed() >= PLAIN_EVERY {
                    let _ = writeln!(out, "{text}");
                    said = Instant::now();
                }
            }
        });
        let result = work();
        drop(done);
        result
    })
}

/// A line said while a ticker's line is shown: over it in a console (the
/// ticker draws its own below on its next tick), plainly into a file.
pub(crate) fn between(text: &str) {
    let mut out = std::io::stdout().lock();
    if std::io::stdout().is_terminal() {
        let _ = writeln!(out, "\r{text:<WIDTH$}");
    } else {
        let _ = writeln!(out, "{text}");
    }
    let _ = out.flush();
}

/// Work counted as it is done, by pieces and by weight (bytes for shaders),
/// said as a progress line while it runs.
pub(crate) struct Progress {
    what: &'static str,
    total: usize,
    total_weight: u64,
    done: AtomicUsize,
    weight_done: AtomicU64,
    began: Instant,
    /// Seconds the rate is measured over.
    window: f64,
}

impl Progress {
    /// `total` pieces of `total_weight` together, the rate measured over the
    /// last `window` seconds.
    pub(crate) fn new(what: &'static str, total: usize, total_weight: u64, window: f64) -> Self {
        Self {
            what,
            total,
            total_weight,
            done: AtomicUsize::new(0),
            weight_done: AtomicU64::new(0),
            began: Instant::now(),
            window: if window.is_finite() && window > SETTLED { window } else { SETTLED },
        }
    }

    /// One more piece done, of `weight`.
    pub(crate) fn add(&self, weight: u64) {
        self.weight_done.fetch_add(weight, Ordering::Relaxed);
        self.done.fetch_add(1, Ordering::Relaxed);
    }

    /// Runs `work` with the progress line said while it runs.
    pub(crate) fn watch<R>(&self, work: impl FnOnce() -> R) -> R {
        // (seconds, pieces, weight) every tick, no older than the window
        let mut samples: VecDeque<(f64, usize, u64)> = VecDeque::new();
        samples.push_back((0.0, 0, 0));
        ticker(
            move || {
                let now = self.began.elapsed().as_secs_f64();
                let (done, weight) = (self.done.load(Ordering::Relaxed), self.weight_done.load(Ordering::Relaxed));
                samples.push_back((now, done, weight));
                while samples.len() > 2 && samples.front().is_some_and(|f| now - f.0 > self.window) {
                    samples.pop_front();
                }
                // the rate shown is the window's too: the average since the
                // start hides a slowdown the ETA already knows of
                let (first, last) = (samples.front().copied().unwrap_or_default(), (now, done, weight));
                let span = last.0 - first.0;
                let rate = (span > 0.0).then(|| last.1.saturating_sub(first.1) as f64 / span);
                let weights: Vec<(f64, u64)> = samples.iter().map(|&(t, _, w)| (t, w)).collect();
                let left = eta(&weights, self.total_weight);
                line(self.what, done.min(self.total), self.total, rate, now, left)
            },
            work,
        )
    }
}

/// Whether the quick look reads a file: (it is a program, its first MiB
/// holds the shader file's magic). `head` is the start of the file.
fn taken(path: &Path, head: &[u8]) -> (bool, bool) {
    let program = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("exe") || e.eq_ignore_ascii_case("dll"));
    let shader_file = memchr::memmem::find(head, victory_game::sgd5::MAGIC).is_some();
    (program, shader_file)
}

/// The start of the file at `path`, at most `HEAD` bytes, into `buf`.
fn head<'a>(path: &Path, buf: &'a mut [u8]) -> &'a [u8] {
    let Ok(mut file) = std::fs::File::open(path) else { return &[] };
    let mut got = 0;
    while got < buf.len() {
        match file.read(&mut buf[got..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => got += n,
        }
    }
    &buf[..got]
}

/// A container still to translate.
struct Job {
    hash: [u8; 32],
    bytes: Vec<u8>,
    /// An earlier run used it (it is in the book).
    in_book: bool,
}

/// The 16 hex digits a run's log names a shader by.
fn short(hash: &[u8; 32]) -> String {
    blake3::Hash::from_bytes(*hash).to_hex()[..16].to_owned()
}

/// What a pass over the shaders came to.
#[derive(Default)]
pub(crate) struct Shaders {
    /// Different containers found.
    found: usize,
    /// Translated now.
    translated: usize,
    /// In the cache already (found there, or put there by another process meanwhile).
    cached: usize,
    /// Why some could not be translated: how many, and one of them.
    failed: BTreeMap<String, (usize, String)>,
    /// Found only in the book of earlier runs (made from pieces).
    only_in_book: usize,
    /// Files read for shaders.
    files_read: usize,
    /// Files too big to read whole, and their size together.
    big_skipped: (usize, u64),
    /// The keys of the compute pipelines the files hold, written down in the
    /// book ahead of a run (`known_pipelines::note_compute`): those left out
    /// on purpose are not among them.
    pub(crate) computes: HashSet<String>,
    /// A stop was asked for before the end.
    stopped: bool,
    seconds: f64,
    /// Seconds of the translating step alone (the finding step is not in it).
    pub(crate) translate_seconds: f64,
    /// User and kernel CPU seconds of the whole process at the end of the
    /// translating step, taken before the benchmark's read-back (`None`
    /// without a recorder, or where the call is not there).
    pub(crate) process_at_translate_end: Option<(f64, f64)>,
}

impl Shaders {
    /// The summary.
    pub(crate) fn say(&self) {
        let failed: usize = self.failed.values().map(|f| f.0).sum();
        println!(
            "Shaders: {} translated, {} already cached, {} could not translate, {}.",
            grouped(self.translated as u64),
            grouped(self.cached as u64),
            grouped(failed as u64),
            clock(self.seconds)
        );
        // the most common reason first
        let mut reasons: Vec<_> = self.failed.iter().collect();
        reasons.sort_by_key(|(_, (n, _))| std::cmp::Reverse(*n));
        for (why, (n, hash)) in reasons {
            println!("  {n:>5}  {why}  (e.g. {hash})");
        }
        println!(
            "  {} different shaders in {} files{}.",
            grouped(self.found as u64),
            grouped(self.files_read as u64),
            if self.only_in_book > 0 {
                format!(", {} of them only in the book of earlier runs on this PC (made from pieces)", grouped(self.only_in_book as u64))
            } else {
                String::new()
            }
        );
        if self.big_skipped.0 > 0 {
            println!(
                "  {} files over {} GiB not read ({:.1} GiB).",
                self.big_skipped.0,
                MAX_FILE >> 30,
                self.big_skipped.1 as f64 / f64::from(1u32 << 30)
            );
        }
        if self.stopped {
            let left = self.found.saturating_sub(self.translated + self.cached + failed);
            println!("  Stopped with {} not translated yet.", grouped(left as u64));
        }
    }

    /// A stop was asked for before the end.
    #[cfg(windows)]
    pub(crate) fn stopped(&self) -> bool {
        self.stopped
    }
}

/// Counters the finding pass's status line reads.
#[derive(Default)]
struct Finding {
    files: AtomicUsize,
    found: AtomicUsize,
    cached: AtomicUsize,
}

impl Finding {
    fn line(&self) -> String {
        let mut out = format!(
            "Finding   {} files read   {} shaders   {} already cached",
            grouped(self.files.load(Ordering::Relaxed) as u64),
            grouped(self.found.load(Ordering::Relaxed) as u64),
            grouped(self.cached.load(Ordering::Relaxed) as u64)
        );
        out.truncate(WIDTH);
        out
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Every shader under `paths` (and in the book of earlier runs) translated
/// into the shader cache a run looks up, on `jobs` threads (default: every
/// logical core). The quick look (`deep` off) reads programs and the files
/// that start with the shader file's magic; a deep one reads every file.
pub(crate) fn shaders(paths: Vec<PathBuf>, jobs: Option<usize>, deep: bool) -> Result<Shaders> {
    shaders_with(paths, jobs, deep, None)
}

/// [`shaders`], with a recorder that takes one record per translation
/// (`victory bench`); without one it is exactly [`shaders`]. A recorder that
/// keeps nothing leaves the shader cache unopened, so every container found
/// is translated and thrown away.
pub(crate) fn shaders_with(
    paths: Vec<PathBuf>,
    jobs: Option<usize>,
    deep: bool,
    recorder: Option<&crate::bench::Recorder>,
) -> Result<Shaders> {
    let began = Instant::now();
    let book_dir = open_with(recorder.is_none_or(|r| r.keeps()))?;
    // The benchmark times what runs use: the host's facts are part of every
    // key, so without a device (or, when entries are kept, a cache folder)
    // it would measure a configuration no run has. `steps` refuses likewise.
    if let Some(recorder) = recorder {
        let ready = if recorder.keeps() {
            victory_hle::modules::d3d12x::precompile_ready()
        } else {
            victory_hle::modules::d3d12x::host_ready()
        };
        ready.map_err(anyhow::Error::msg)?;
    }
    let threads = jobs
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get()))
        .max(1);
    let mut out = Shaders::default();

    // Find: every file under the roots, then the containers in them.
    let mut files: Vec<(PathBuf, u64)> = Vec::new();
    for root in &paths {
        for entry in walkdir::WalkDir::new(root).into_iter().filter_map(Result::ok) {
            // (texture, movie, sound and metadata packs hold no containers:
            // not read even by a deep look; upstream 5732b3df)
            if entry.file_type().is_file() && may_hold_shaders(entry.path()) {
                files.push((entry.path().to_path_buf(), entry.metadata().map_or(0, |m| m.len())));
            }
        }
    }
    let seen: Mutex<HashSet<[u8; 32]>> = Mutex::new(HashSet::new());
    let found: Mutex<Vec<Job>> = Mutex::new(Vec::new());
    // The compute pipelines the files hold, by key (see `Shaders::computes`).
    let computes: Mutex<HashSet<String>> = Mutex::new(HashSet::new());
    let finding = Finding::default();
    // Reads one file whole and keeps what of it is new and not cached.
    let take = |path: &Path| {
        let Ok(data) = std::fs::read(path) else { return };
        finding.files.fetch_add(1, Ordering::Relaxed);
        let containers = sources(&data);
        let next = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..threads.min(containers.len()) {
                s.spawn(|| {
                    let mut mine = Vec::new();
                    while let Some(c) = containers.get(next.fetch_add(1, Ordering::Relaxed)) {
                        if stopped() {
                            break;
                        }
                        // a packed record that does not inflate is no container
                        let Some(bytes) = c.bytes() else { continue };
                        let hash = *blake3::hash(&bytes).as_bytes();
                        if !lock(&seen).insert(hash) {
                            continue;
                        }
                        finding.found.fetch_add(1, Ordering::Relaxed);
                        // A compute pipeline is this container alone: written
                        // down now, cached or not, so that the pipelines step
                        // makes it on a PC no run has written anything down on.
                        #[cfg(windows)]
                        if let Some(key) = victory_hle::known_pipelines::note_compute(&bytes) {
                            lock(&computes).insert(key);
                        }
                        if victory_hle::modules::d3d12x::cached_already(&bytes) {
                            finding.cached.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                        // (the inflated record is the only copy: kept as it is;
                        // only misses are kept, so a second run holds nothing)
                        mine.push(Job { hash, bytes: bytes.into_owned(), in_book: false });
                    }
                    lock(&found).extend(mine);
                });
            }
        });
        // `data` goes here, before the next file is read
    };
    let mut read = vec![false; files.len()];
    let mut big = |size: u64| {
        out.big_skipped.0 += 1;
        out.big_skipped.1 += size;
    };
    // The hashes the book holds, and how many of its containers no file gave.
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut in_book: HashSet<[u8; 32]> = HashSet::new();
    // The book as earlier runs left it, taken before any file is read: the
    // files pass notes their compute containers into the same file while it
    // reads (`note_compute`, written out every 2 s), and those are this
    // run's, not what an earlier run used. Only the record heads are walked.
    #[cfg(windows)]
    let before = victory_hle::known_pipelines::kept(&book_dir);
    let from_book = AtomicUsize::new(0);
    ticker(
        || finding.line(),
        || {
            let mut buf = vec![0u8; if deep { 0 } else { HEAD }];
            let mut shader_files = 0;
            for (n, (path, size)) in files.iter().enumerate() {
                if stopped() {
                    break;
                }
                if !deep {
                    let (program, magic) = taken(path, head(path, &mut buf));
                    if !program && !magic {
                        continue;
                    }
                    shader_files += usize::from(magic);
                }
                read[n] = true;
                if *size > MAX_FILE {
                    big(*size);
                    continue;
                }
                take(path);
            }
            // The title's own executable holds a few packed records, so
            // finding some says nothing of the shader file: when no file
            // began with its magic, it lies deeper in one, and every file is read.
            if !deep && shader_files == 0 && !stopped() {
                between("No file starts with the shader file's mark: every file is read instead.");
                for (n, (path, size)) in files.iter().enumerate() {
                    if stopped() {
                        break;
                    }
                    if read[n] {
                        continue;
                    }
                    if *size > MAX_FILE {
                        big(*size);
                        continue;
                    }
                    take(path);
                }
            }

            // The book: what earlier runs on this PC used, among it the
            // containers the layer made from pieces, which no file holds.
            #[cfg(windows)]
            if !stopped()
                && let Some(book) = before.as_ref()
            {
                in_book.extend(book.places.iter().map(|p| p.0));
                // one of each, and only those the files did not give
                let unseen: Vec<usize> = {
                    let seen = lock(&seen);
                    let mut first = HashSet::new();
                    (0..book.places.len())
                        .filter(|&n| {
                            let hash = book.places[n].0;
                            !seen.contains(&hash) && first.insert(hash)
                        })
                        .collect()
                };
                let next = AtomicUsize::new(0);
                std::thread::scope(|s| {
                    for _ in 0..threads.min(unseen.len()) {
                        s.spawn(|| {
                            let mut mine = Vec::new();
                            while let Some(&n) = unseen.get(next.fetch_add(1, Ordering::Relaxed)) {
                                if stopped() {
                                    break;
                                }
                                let Some(bytes) = book.read(n) else { continue };
                                let hash = book.places[n].0;
                                // a record that does not hash to its name is not used
                                if *blake3::hash(&bytes).as_bytes() != hash {
                                    continue;
                                }
                                finding.found.fetch_add(1, Ordering::Relaxed);
                                from_book.fetch_add(1, Ordering::Relaxed);
                                if victory_hle::modules::d3d12x::cached_already(&bytes) {
                                    finding.cached.fetch_add(1, Ordering::Relaxed);
                                    continue;
                                }
                                mine.push(Job { hash, bytes, in_book: true });
                            }
                            lock(&found).extend(mine);
                        });
                    }
                });
            }
            #[cfg(not(windows))]
            let _ = &book_dir;
        },
    );
    // What the files' compute pipelines added to the book is on disk before
    // anything reads the book back (`warm`), a stop or not.
    #[cfg(windows)]
    victory_hle::known_pipelines::write_noted();
    out.computes = computes.into_inner().unwrap_or_else(|e| e.into_inner());
    out.files_read = finding.files.load(Ordering::Relaxed);
    out.found = finding.found.load(Ordering::Relaxed);
    out.cached = finding.cached.load(Ordering::Relaxed);
    out.only_in_book = from_book.into_inner();
    let mut todo = found.into_inner().unwrap_or_else(|e| e.into_inner());
    // a container a file gave that an earlier run also used goes first too
    for job in &mut todo {
        job.in_book |= in_book.contains(&job.hash);
    }

    // Order: what earlier runs used first; within that by hash, which
    // mixes heavy and light programs so the rate settles at once.
    todo.sort_unstable_by(|a, b| (!a.in_book, a.hash).cmp(&(!b.in_book, b.hash)));

    // Translate: one list for every thread, the total known before the
    // first one starts.
    if !todo.is_empty() && !stopped() {
        let translating = Instant::now();
        let weight: u64 = todo.iter().map(|j| j.bytes.len() as u64).sum();
        let progress = Progress::new("Shaders", todo.len(), weight, SHADER_WINDOW);
        let next = AtomicUsize::new(0);
        let (translated, cached) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let failed = Mutex::new(BTreeMap::<String, (usize, String)>::new());
        progress.watch(|| {
            std::thread::scope(|s| {
                for _ in 0..threads.min(todo.len()) {
                    s.spawn(|| {
                        // this worker's records, handed over once at its end
                        let mut records = Vec::new();
                        loop {
                            let at = next.fetch_add(1, Ordering::Relaxed);
                            let Some(job) = todo.get(at) else { break };
                            if stopped() {
                                break;
                            }
                            // a translation that panics is that shader's failure, not the end
                            // of every worker (upstream 108a08d1)
                            let translate = || contain_panic(|| victory_hle::modules::d3d12x::precompile(&job.bytes));
                            let done = match recorder {
                                Some(recorder) => {
                                    let (done, record) = recorder.measure(at, &job.hash, &job.bytes, translate);
                                    records.push(record);
                                    done
                                }
                                None => translate(),
                            };
                            match done {
                                Ok(false) => {
                                    translated.fetch_add(1, Ordering::Relaxed);
                                }
                                // another process (a game, a second precompile) got there first
                                Ok(true) => {
                                    cached.fetch_add(1, Ordering::Relaxed);
                                }
                                Err(why) => {
                                    let mut failed = lock(&failed);
                                    failed.entry(why).or_insert_with(|| (0, short(&job.hash))).0 += 1;
                                }
                            }
                            progress.add(job.bytes.len() as u64);
                        }
                        if let Some(recorder) = recorder {
                            recorder.merge(records);
                        }
                    });
                }
            });
        });
        out.translate_seconds = translating.elapsed().as_secs_f64();
        // CPU is read here, before the read-back's file opens and hashing.
        if recorder.is_some() {
            out.process_at_translate_end = crate::bench::process_seconds();
        }
        // The entries the benchmark's records point at are read back now,
        // after the rate was taken.
        if let Some(recorder) = recorder {
            let views: Vec<&[u8]> = todo.iter().map(|j| &j.bytes[..]).collect();
            recorder.read_back(&views, threads, &victory_hle::modules::d3d12x::entry_path);
        }
        out.translated = translated.into_inner();
        out.cached += cached.into_inner();
        out.failed = failed.into_inner().unwrap_or_else(|e| e.into_inner());
    }
    out.stopped = stopped();
    out.seconds = began.elapsed().as_secs_f64();
    Ok(out)
}

/// Whether a file of this extension may hold shader containers: texture,
/// movie, sound and metadata packs cannot, and are not read (upstream
/// 5732b3df, e3da90e5). A file with no extension may. Also the offline
/// batch's filter (`translate`).
pub(crate) fn may_hold_shaders(path: &Path) -> bool {
    match path.extension().and_then(|e| e.to_str()) {
        None => true,
        Some(ext) => !matches!(
            ext.to_ascii_lowercase().as_str(),
            "ttpf" | "png" | "jpg" | "jpeg" | "dds" | "bik" | "bk2" | "wem" | "bnk" | "xml" | "pri" | "config" | "alignmentchunk"
        ),
    }
}

/// Runs one shader's translation so that a panic is that shader's failure
/// (named in the summary) instead of escaping a scoped worker and ending the
/// whole precompile (upstream 108a08d1).
fn contain_panic<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(result) => result,
        Err(payload) => Err(format!("translation panicked: {}", panic_text(payload.as_ref()))),
    }
}

/// What a caught panic said, for the failure summary.
fn panic_text(payload: &(dyn std::any::Any + Send)) -> &str {
    if let Some(text) = payload.downcast_ref::<&str>() {
        text
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text
    } else {
        "non-string panic"
    }
}

/// How [`steps`] (and its pipelines phase) came to an end.
#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ended {
    /// Everything asked for was done.
    Whole,
    /// The shaders were done, the pipelines skipped: this PC's Direct3D 12
    /// runs below the shader model they need, so none could be made.
    NoPipelines,
    /// Ctrl+C: what was done is kept, the rest is left for the next time.
    Stopped,
}

/// The shaders under `roots`, then (unless `shaders_only`) the pipelines
/// earlier runs drew with (`every`: all they created) and the library the
/// runs start with: `victory precompile` and `victory preload`. At idle
/// priority, Ctrl+C a stop. How far it came.
#[cfg(windows)]
pub(crate) fn steps(roots: Vec<PathBuf>, jobs: Option<usize>, deep: bool, every: bool, shaders_only: bool) -> Result<Ended> {
    let began = Instant::now();
    low_priority();
    watch_for_stop();
    open()?;
    // No device or no cache folder: every translation would be wasted, and
    // the summary would still count it. Said before anything is counted.
    victory_hle::modules::d3d12x::precompile_ready().map_err(anyhow::Error::msg)?;
    let shaders = shaders(roots, jobs, deep)?;
    shaders.say();
    if shaders.stopped() {
        return Ok(Ended::Stopped);
    }
    // Ctrl+C stays a stop: the processes `warm` starts are in this console
    // and end at it too, which `warm` tells from a crash (none of their
    // pipelines is named bad for it).
    let ended = if shaders_only { Ended::Whole } else { pipelines(every, &shaders.computes)? };
    if ended == Ended::Stopped {
        return Ok(ended);
    }
    println!("Done in {}.", clock(began.elapsed().as_secs_f64()));
    Ok(ended)
}

/// The pipelines phase of [`steps`]: those earlier runs drew with and the
/// compute pipelines the files hold (`computes`; `every`: all the book has)
/// made in processes of their own, so that the driver's cache has them, then
/// those a run makes while it loads, and the slow ones, stored in the library
/// the runs start with. How far it came.
#[cfg(windows)]
fn pipelines(every: bool, computes: &HashSet<String>) -> Result<Ended> {
    let dir = warm::folder()?;
    // Below shader model 6.6 the host refuses every pipeline, and each would
    // still go into the done list: none is made then.
    let needed = victory_hle::streamline::SHADER_MODEL_NEEDED;
    let model = victory_hle::streamline::highest_shader_model();
    if !model.is_some_and(|m| m >= needed) {
        let runs = model.map_or_else(|| "no Direct3D 12 device answered".to_owned(), |(a, b)| format!("it runs {a}.{b}"));
        println!(
            "Pipelines: skipped. They need shader model {}.{}, which this PC's Direct3D 12 does not run yet ({runs}).",
            needed.0, needed.1
        );
        println!("A start through PLAY.cmd fetches Microsoft's newer runtime that does: precompile again after it.");
        return Ok(Ended::NoPipelines);
    }
    // (the files' compute pipelines are in the book by now: empty, the files held none)
    if victory_hle::known_pipelines::count(&dir) == 0 {
        println!("Pipelines: none known yet, and the files hold no compute pipeline to make.");
        println!("Graphics pipelines are written down while the game runs: play, then precompile again.");
        return Ok(Ended::Whole);
    }
    // Those earlier runs drew with and the files' compute pipelines, unless
    // every one the book has is asked for.
    let drawn = (!every).then(|| warm::drawn_with(&dir));
    // the compute pipelines no run drew with yet: known from the files alone
    let from_files = drawn.as_ref().map_or(0, |d| computes.iter().filter(|k| !d.contains(*k)).count());
    let asked = drawn.map(|mut d| {
        d.extend(computes.iter().cloned());
        d
    });
    let which = asked.as_ref().map_or(warm::Which::Every, warm::Which::Keys);
    let made = warm::run(None, None, false, which, None)?;
    println!(
        "Pipelines: {} made, {} made before, {} have no host pipeline, {} {}, {}.",
        grouped(made.made as u64),
        grouped(made.before as u64),
        grouped(made.refused as u64),
        grouped(made.crashed as u64),
        if made.crashed == 1 { "ended its process" } else { "ended their process" },
        clock(made.seconds)
    );
    if from_files > 0 {
        println!(
            "  {} of the {} asked for are compute pipelines known from the game's files alone (no run drew with them yet).",
            grouped(from_files as u64),
            grouped(made.asked as u64)
        );
    }
    if made.stopped {
        return Ok(Ended::Stopped);
    }
    let (stored, asked) = warm::into_library(None, computes)?;
    println!("Library: {} of {} stored.", grouped(stored as u64), grouped(asked as u64));
    // what `--every-pipeline` would add
    let more = made.known.saturating_sub(made.asked);
    if !every && more > 0 {
        println!(
            "  {} more are known that no run drew with: --every-pipeline makes them too (much longer).",
            grouped(more as u64)
        );
    }
    Ok(if stopped() { Ended::Stopped } else { Ended::Whole })
}

/// What a precompile is, said before it begins.
#[cfg(windows)]
fn explain() {
    println!();
    println!("Precompiling: every shader found in the game's folder is translated into the shader cache, with");
    println!("the settings a start with these options plays with; then the compute pipelines the files hold and");
    println!("the pipelines earlier runs on this PC made are built. The game itself is not started.");
    println!("Not everything can be known before the game has run: the shaders the layer builds from pieces");
    println!("and the graphics pipelines are known only once the game has run on this PC (a precompile after");
    println!("that run makes them).");
    println!("What is done is kept: stopped (Ctrl+C, or close this window), the next precompile goes on from there.");
    // cmd.exe gets the same Ctrl+C: its "Terminate batch job (Y/N)?" ends PRECOMPILE.cmd or PLAY.cmd on a Y
    println!("Started from PRECOMPILE.cmd or PLAY.cmd: after Ctrl+C answer N to \"Terminate batch job\", so the summary stays and the rest goes on.");
    println!();
}

/// The file a whole precompile leaves its mark in, beside the book: the
/// offer is not made again for that build and those settings.
#[cfg(windows)]
const DONE: &str = "precompile-done.txt";
/// The file the mark of the last offer goes into: asked once, a "no" is
/// not asked again until the build or the settings change.
#[cfg(windows)]
const ASKED: &str = "precompile-asked.txt";
/// The status `--offer` ends with when a precompile is worth offering
/// (PLAY.cmd asks then); 0 when it is not.
#[cfg(windows)]
const WORTH_OFFERING: i32 = 10;

/// A mark of what a precompile's shaders hang on that needs no device: this
/// program's bytes (a build, as play's warm-up mark names one: the
/// translator's source is in them) and `name=value` for every switch the
/// translator reads (`values`, unset as empty), as 16 hex digits.
#[cfg(windows)]
fn mark_of(program: &[u8], values: &[(&str, Option<String>)]) -> String {
    let mut hasher = blake3::Hasher::new();
    // the length first: the program's bytes cannot run into the names
    hasher.update(&(program.len() as u64).to_le_bytes());
    hasher.update(program);
    for (name, value) in values {
        hasher.update(name.as_bytes());
        hasher.update(b"=");
        if let Some(value) = value {
            hasher.update(value.as_bytes());
        }
        // each pair ended, so that no two lists hash alike
        hasher.update(&[0]);
    }
    hasher.finalize().to_hex().as_str()[..16].to_owned()
}

/// [`mark_of`] for this program and the environment as it is now (after
/// `play::settle`). Not warm's fingerprint: that one holds the whole list of
/// static samplers, which grows as runs meet new ones, and needs a device.
/// `None`: this program's own file could not be read.
#[cfg(windows)]
fn mark() -> Option<String> {
    let program = std::env::current_exe().ok()?;
    let bytes = std::fs::read(&program).ok()?;
    // every switch of the translator, with the value a start would have
    let values: Vec<(&str, Option<String>)> = victory_shader::emit::switches()
        .map(|name| (name, std::env::var_os(name).map(|v| v.to_string_lossy().into_owned())))
        .collect();
    Some(mark_of(&bytes, &values))
}

/// Whether a precompile is worth offering: the mark `now` is neither the one
/// a whole precompile left (`done`) nor the one last offered (`asked`).
/// With the shader cache empty (`empty_cache`) what a precompile did is gone,
/// so `done` does not count; a "no" to this mark still does.
/// An empty mark is never offered for.
#[cfg(windows)]
fn due(done: &str, asked: &str, now: &str, empty_cache: bool) -> bool {
    let now = now.trim();
    !now.is_empty() && (empty_cache || done.trim() != now) && asked.trim() != now
}

/// Whether the shader cache in `dir` holds no translation. The entries lie a
/// folder of two hex digits deep, so folders left with nothing in them count
/// as none; it stops at the first folder that holds something.
#[cfg(windows)]
fn no_translations(dir: &Path) -> bool {
    let Ok(folders) = std::fs::read_dir(dir) else { return true };
    !folders
        .filter_map(Result::ok)
        .any(|folder| std::fs::read_dir(folder.path()).is_ok_and(|mut d| d.next().is_some()))
}

/// `--offer`: status 10 when a precompile is worth offering (and the offer is
/// written down, so it is made once), else 0. Both files lie in the cache
/// folder, so an emptied or moved cache offers again, and so does one full of
/// an older build's entries. No device is opened and nothing is translated.
#[cfg(windows)]
fn offer() -> Result<()> {
    let Some(now) = mark() else {
        // nothing to tell this build by: nothing is offered
        return Ok(());
    };
    let dir = warm::folder()?;
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default();
    // the shaders folder emptied while the pipelines folder stayed
    let empty_cache = no_translations(&victory_core::Config::load()?.cache_subdir("shaders")?);
    if !due(&read(DONE), &read(ASKED), &now, empty_cache) {
        return Ok(());
    }
    // offered from now on, whatever the answer is
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let asked = dir.join(ASKED);
    std::fs::write(&asked, &now).with_context(|| format!("writing {}", asked.display()))?;
    let _ = std::io::stdout().flush();
    std::process::exit(WORTH_OFFERING)
}

/// The precompile itself, once `play::settle` has put the settings into the
/// environment: the shaders of `exe`'s folder, then (without
/// `--shaders-only`) the pipelines and the library the runs start with, as
/// `victory preload` makes them. `--offer` only says whether one is due.
#[cfg(windows)]
pub(crate) fn run(o: &play::Precompile, exe: &Path) -> Result<()> {
    // The question first, before the priority or a device: it is asked at every start.
    if o.offer {
        return offer();
    }
    // The mark of the settings this precompile translates under, taken before it begins.
    let mark = mark();
    explain();
    // The title's folder: the executable is in its plain, whole form (`settle`).
    let folder = exe
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .with_context(|| format!("no folder around {}", exe.display()))?
        .to_path_buf();
    let ended = steps(vec![folder], o.jobs, o.deep, o.every_pipeline, o.shaders_only)?;
    if ended == Ended::Stopped {
        exit_stopped();
    }
    // Only a whole precompile (shaders and pipelines both) ends the offer.
    if ended == Ended::Whole
        && !o.shaders_only
        && let Some(mark) = mark
    {
        let done = warm::folder()?.join(DONE);
        if let Err(e) = std::fs::write(&done, mark) {
            // the work is kept all the same: only the offer is made once more
            println!("(Could not write {}: {e}. PLAY.cmd offers a precompile again.)", done.display());
        }
        // This mark's offer is settled by the precompile itself: should the
        // shader cache be emptied later, the offer is made again.
        let _ = std::fs::remove_file(done.with_file_name(ASKED));
    }
    Ok(())
}

#[cfg(test)]
mod tests {

    /// Packs that cannot hold containers are passed over, whatever the case
    /// of their extension; unknown and extensionless files are read.
    #[test]
    fn only_files_that_may_hold_shaders_are_read() {
        use std::path::Path;
        for ext in ["ttpf", "png", "jpg", "jpeg", "dds", "bik", "bk2", "wem", "bnk", "xml", "pri", "config", "alignmentchunk"] {
            assert!(!super::may_hold_shaders(Path::new(&format!("asset.{ext}"))));
            assert!(!super::may_hold_shaders(Path::new(&format!("asset.{}", ext.to_ascii_uppercase()))));
        }
        for path in ["game.exe", "chunk.bin", "shader.pack", "no-extension"] {
            assert!(super::may_hold_shaders(Path::new(path)));
        }
    }

    /// A panic in one translation is its failure, with what it said.
    #[test]
    fn a_panicking_translation_is_a_failure() {
        let got: Result<bool, String> = super::contain_panic(|| panic!("boom"));
        assert_eq!(got, Err("translation panicked: boom".to_owned()));
        assert_eq!(super::contain_panic(|| Ok::<_, String>(true)), Ok(true));
    }

    use super::*;

    /// 100 a second for ten seconds, then 10 a second: the ETA is the
    /// recent rate's, not the average since the start.
    #[test]
    fn eta_follows_the_recent_rate() {
        let fast: Vec<(f64, u64)> = (0..=20u32).map(|i| (f64::from(i) * 0.5, u64::from(i) * 50)).collect();
        // 1,000 done of 2,000 at 100 a second
        assert!((eta(&fast, 2000).unwrap() - 10.0).abs() < 1e-9);
        // the next ten seconds at 10 a second, the window holding only them
        let slow: Vec<(f64, u64)> = (0..=20u32).map(|i| (10.0 + f64::from(i) * 0.5, 1000 + u64::from(i) * 5)).collect();
        assert!((eta(&slow, 2000).unwrap() - 90.0).abs() < 1e-9);
        // nothing left
        assert_eq!(eta(&slow, 1100), Some(0.0));
    }

    #[test]
    fn eta_waits_for_two_seconds_and_for_a_rate() {
        assert_eq!(eta(&[], 10), None);
        assert_eq!(eta(&[(0.0, 0)], 10), None);
        // a rate over 1.5 s is not trusted yet
        assert_eq!(eta(&[(0.0, 0), (1.5, 5)], 10), None);
        // two seconds and more, but nothing done in them
        assert_eq!(eta(&[(0.0, 4), (3.0, 4)], 10), None);
        assert!(eta(&[(0.0, 0), (2.0, 4)], 10).is_some());
    }

    #[test]
    fn the_line_fits_a_console() {
        let ordinary = line("Shaders", 9120, 14044, Some(310.4), 29.0, Some(16.0));
        assert_eq!(ordinary, "Shaders    9,120 / 14,044   64.9%    310/s  elapsed 0:29  ETA 0:16");
        let unsettled = line("Shaders", 0, 14044, None, 0.5, None);
        assert!(unsettled.ends_with("ETA --:--"), "{unsettled}");
        // large numbers, long hours: still one line of plain characters
        for l in [
            line("Pipelines", 987_654, 1_234_567, Some(12_345.6), 35_999.0, Some(35_999.0)),
            line("Shaders", 99_999_999, 99_999_999, Some(f64::MAX), 1e12, Some(f64::INFINITY)),
        ] {
            assert!(l.len() <= WIDTH && l.is_ascii(), "{l}");
        }
        let long = line("Pipelines", 987_654, 1_234_567, Some(12_345.6), 35_999.0, Some(35_999.0));
        assert!(long.ends_with("ETA 9:59:59"), "{long}");
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(1_234_567), "1,234,567");
        assert_eq!(clock(3600.0), "1:00:00");
    }

    /// The mark names a build and the translator's settings, and nothing else.
    #[cfg(windows)]
    #[test]
    fn the_mark_follows_the_build_and_the_switches() {
        let on = [("VICTORY_EARLY_DEPTH", Some("1".to_owned())), ("VICTORY_SHADER_OPT", None)];
        let a = mark_of(b"program", &on);
        assert_eq!(a.len(), 16);
        assert!(a.bytes().all(|b| b.is_ascii_hexdigit()));
        // the same build and settings: the same mark
        assert_eq!(a, mark_of(b"program", &on));
        // another build
        assert_ne!(a, mark_of(b"program2", &on));
        // a switch changed, or set where it was not
        assert_ne!(a, mark_of(b"program", &[("VICTORY_EARLY_DEPTH", Some("0".to_owned())), ("VICTORY_SHADER_OPT", None)]));
        assert_ne!(
            a,
            mark_of(b"program", &[("VICTORY_EARLY_DEPTH", Some("1".to_owned())), ("VICTORY_SHADER_OPT", Some("1".to_owned()))])
        );
        // a value cannot slide into the next name
        assert_ne!(mark_of(b"", &[("A", Some("B".to_owned())), ("C", None)]), mark_of(b"", &[("A", None), ("BC", None)]));
    }

    /// Offered once for a mark: not after a whole precompile, not after a "no".
    #[cfg(windows)]
    #[test]
    fn a_precompile_is_offered_once_per_mark() {
        // nothing yet: offered
        assert!(due("", "", "0123456789abcdef", false));
        // offered before, or done (a file may end in a new line)
        assert!(!due("", "0123456789abcdef", "0123456789abcdef", false));
        assert!(!due("0123456789abcdef\r\n", "", "0123456789abcdef", false));
        // a new build or new settings: offered again
        assert!(due("0123456789abcdef", "0123456789abcdef", "fedcba9876543210", false));
        // no mark: never
        assert!(!due("", "", "", false));
        assert!(!due("", "", "", true));
        // done, then the shader cache emptied: offered again
        assert!(due("0123456789abcdef", "", "0123456789abcdef", true));
        // a "no" to this mark holds, emptied cache or not
        assert!(!due("", "0123456789abcdef", "0123456789abcdef", true));
    }

    /// A shader cache is empty with no folders, or with folders that hold nothing.
    #[cfg(windows)]
    #[test]
    fn an_emptied_shader_cache_is_told_apart() {
        let dir = std::env::temp_dir().join(format!("victory-no-translations-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // no folder at all, then a folder with nothing in it
        assert!(no_translations(&dir));
        std::fs::create_dir_all(dir.join("ab")).expect("a folder");
        assert!(no_translations(&dir));
        // one entry two hex digits deep
        std::fs::write(dir.join("ab").join("cdef"), b"x").expect("an entry");
        assert!(!no_translations(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_quick_look_takes_programs_and_shader_files() {
        let mut shader_file = vec![0u8; 64];
        shader_file.extend_from_slice(victory_game::sgd5::MAGIC);
        assert_eq!(taken(Path::new(r"C:\g\Title.EXE"), b"MZ"), (true, false));
        assert_eq!(taken(Path::new(r"C:\g\x.Dll"), b"MZ"), (true, false));
        assert_eq!(taken(Path::new(r"C:\g\pack.bin"), &shader_file), (false, true));
        assert_eq!(taken(Path::new(r"C:\g\movie.bk2"), b"BIKi"), (false, false));
        assert_eq!(taken(Path::new(r"C:\g\exe"), &[]), (false, false));
    }
}
