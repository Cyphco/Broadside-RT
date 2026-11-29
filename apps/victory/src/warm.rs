//! `victory warm`: host pipelines made ahead of a run (`known_pipelines`), in
//! processes of their own: a compiler that crashes or hangs costs one pipeline.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use victory_hle::known_pipelines as known;

use crate::precompile;

/// Pipelines a process makes before another takes its place: the compiler's
/// and the translations' memory goes with it.
const AT_ONCE: usize = 40;
/// A pipeline that takes longer is taken for one the compiler hangs on.
const LONGEST: Duration = Duration::from_secs(180);

/// As the runs count one that takes long.
const SLOW_MS: f64 = 1000.0;
/// The span the pipelines' rate (and with it the ETA) is measured over: one
/// takes a millisecond, the next a minute, so it is longer than the shaders'.
const PIPELINE_WINDOW: f64 = 30.0;
/// The library is written out at most this often while pipelines are stored,
/// so that a stop (or a closed window) keeps what was stored. By time, not by
/// count: each save writes the whole library (more than a GB once the runs
/// have filled it) and holds every store off while it does.
const KEEP_EVERY: Duration = Duration::from_secs(60);
/// The status Windows gives a process ended by Ctrl+C, Ctrl+Break or a
/// closed console (`STATUS_CONTROL_C_EXIT`).
const CONTROL_C_EXIT: i32 = 0xC000_013A_u32 as i32;

/// The `pipelines` folder beside the shader cache, where the runs write the
/// pipelines down.
pub(crate) fn folder() -> Result<PathBuf> {
    let cfg = victory_core::Config::load()?;
    Ok(cfg.cache_subdir("shaders")?.with_file_name("pipelines"))
}

/// Which of the known pipelines [`run`] makes.
pub(crate) enum Which<'a> {
    /// Every one the title ever created.
    Every,
    /// Those earlier runs made while they loaded (the early list): `--used`.
    Used,
    /// Those with these keys ([`drawn_with`]: what earlier runs drew with).
    Keys(&'a HashSet<String>),
}

/// What a [`run`] came to.
#[derive(Default)]
pub(crate) struct Made {
    /// Pipelines known (written down by the runs).
    pub(crate) known: usize,
    /// Of those, the ones [`Which`] asked for.
    pub(crate) asked: usize,
    /// Of those, the ones made before (under this fingerprint).
    pub(crate) before: usize,
    /// Made now, with a host pipeline.
    pub(crate) made: usize,
    /// Made now, but the host has no pipeline for them.
    pub(crate) refused: usize,
    /// Ended the process that made them (named in `warm-bad.txt`).
    pub(crate) crashed: usize,
    /// A stop was asked for before the end.
    pub(crate) stopped: bool,
    pub(crate) seconds: f64,
}

/// The keys of the pipelines earlier runs drew with: the early list (those
/// made while a run loads) and the slow list (those that took a second or
/// more), read as the runs write them.
pub(crate) fn drawn_with(dir: &Path) -> HashSet<String> {
    let read = |file: &str| std::fs::read_to_string(dir.join(file)).unwrap_or_default();
    let (early, slow) = (read("early-pipelines.txt"), read("slow-pipelines.txt"));
    // the early list a key a line; the slow list `key ms`, with empty lines between
    let early = early.lines().filter(|l| !l.is_empty());
    let slow = slow.lines().filter_map(|l| l.split(' ').next()).filter(|k| !k.is_empty());
    early.chain(slow).map(str::to_owned).collect()
}

/// What the pipelines made here are made for (`known::fingerprint`'s translator
/// and driver, this program's path and the card), as 16 hex digits, and the
/// card's name. The driver keeps what is made here by program path and card:
/// made by another copy of this program, or on the other card of a PC with
/// two, a pipeline is not made for this one (v2026.11.27.8 made them all on an
/// RTX 5060 Ti while the runs played on the RTX 5070 beside it: black parts in
/// the picture where the 5070 had not made a pipeline yet).
fn fingerprint() -> (String, String) {
    let program = std::env::current_exe().map(|p| p.to_string_lossy().to_lowercase()).unwrap_or_default();
    let card = victory_shader::emit::host::hardware_adapter().map(|(_, name, _)| name).unwrap_or_default();
    let mut h = blake3::Hasher::new();
    h.update(known::fingerprint().as_bytes());
    h.update(program.as_bytes());
    h.update(card.as_bytes());
    (h.finalize().to_hex()[..16].to_owned(), card)
}

/// The keys `warm-bad.txt` (`text`) holds against `fingerprint`: a pipeline
/// that ended a process stays out until the translator, the driver, this
/// program's path or the card changes, then it is tried again. Lines are
/// `<key> fp=<fingerprint> <why>` (the key first, as the older readers of the
/// journal take it), `<fingerprint> <key>` from builds that put it first, or
/// `<key> <why>` without one from builds before: those stay out whatever
/// the fingerprint. From TaynanGT's Vice-Tay#316, adapting BlueCatsz's
/// Belobug#294.
fn bad_keys<'a>(text: &'a str, fingerprint: &str) -> HashSet<&'a str> {
    let hex = |word: &str, len| word.len() == len && word.bytes().all(|b| b.is_ascii_hexdigit());
    text.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let first = words.next()?;
            let second = words.next();
            let (key, recorded) = match second {
                Some(key) if hex(first, 16) && hex(key, 32) => (key, Some(first)),
                _ => (first, second.and_then(|word| word.strip_prefix("fp=")).filter(|fp| hex(fp, 16))),
            };
            (hex(key, 32) && recorded.is_none_or(|fp| fp.eq_ignore_ascii_case(fingerprint))).then_some(key)
        })
        .collect()
}

fn used_list_has_pipelines(list: &str) -> bool {
    list.lines().any(|line| !line.trim().is_empty())
}

/// Whether an earlier run left pipelines for `preload` to select by default.
/// A missing list is normal before the first run; other read errors are not
/// silently turned into an expensive all-pipeline warm-up.
pub fn used_pipelines_recorded() -> Result<bool> {
    let file = folder()?.join("early-pipelines.txt");
    match std::fs::read_to_string(&file) {
        Ok(list) => Ok(used_list_has_pipelines(&list)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e).with_context(|| format!("reading {}", file.display())),
    }
}

pub(crate) fn run(jobs: Option<usize>, limit: Option<usize>, again: bool, which: Which<'_>, these: Option<String>) -> Result<Made> {
    // `VICTORY_WARM_SHARED` applies to `--used` alone (upstream's `used` flag).
    let used = matches!(which, Which::Used);
    let dir = folder()?;
    if let Some(these) = these {
        // (a process of its own: it ends in there)
        make(&dir, &these)?;
        return Ok(Made::default());
    }
    let began = Instant::now();
    // (A first preload on a PC no run has written pipelines down on yet: none known.)
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    victory_hle::known_pipelines::use_translations(dir.with_file_name("shaders"));
    // The driver keeps what is made here by program path and card: made by
    // another copy of this program, or on the other card of a PC with two, a
    // pipeline is not made for this one (v2026.11.27.8 made them all on an RTX
    // 5060 Ti while the runs played on the RTX 5070 beside it: black parts in
    // the picture where the 5070 had not made a pipeline yet).
    //
    // `VICTORY_WARM_SHARED=1` (with `--used`): the pipelines are also stored in the host
    // pipeline library (`fill_library`), which is named by what is in a pipeline and not
    // by program, so the mark is made without the program's path and any copy of this
    // program with the same translator, driver, card and samplers takes it as done.
    let shared = shared_on() && used;
    let (fingerprint, card) = fingerprint();
    let fingerprint = if shared { mark_fingerprint(&known::fingerprint(), "", &card, true) } else { fingerprint };
    if shared_on() && !used {
        println!("VICTORY_WARM_SHARED applies to `warm --used` only: this warm keeps the driver's cache, as before");
    }
    let done_file = dir.join("warm-done.txt");
    let bad_file = dir.join("warm-bad.txt");
    let keys = known::keys(&dir);
    let listed = std::fs::read_to_string(&done_file).unwrap_or_default();
    // A shared mark means "stored in the library": without the library's file it is not trusted.
    let library_dir = library_folder(&dir, std::env::var_os("VICTORY_LIBRARY_DIR"));
    let library_there = !shared || library_dir.join(LIBRARY_FILE).is_file();
    if !library_there {
        println!("VICTORY_WARM_SHARED: no {LIBRARY_FILE} in {}, earlier marks do not count", library_dir.display());
    }
    let mut done: HashSet<&str> = HashSet::new();
    for line in listed.lines() {
        if let Some((of, key)) = line.split_once(' ')
            && of == fingerprint
            && library_there
        {
            done.insert(key);
        }
    }
    // `--again` and `VICTORY_WARM_BAD=0`: those that ended a process are tried again too.
    let listed_bad = if again || std::env::var_os("VICTORY_WARM_BAD").is_some_and(|v| v == "0") {
        String::new()
    } else {
        std::fs::read_to_string(&bad_file).unwrap_or_default()
    };
    let bad = bad_keys(&listed_bad, &fingerprint);
    let early = std::fs::read_to_string(dir.join("early-pipelines.txt")).unwrap_or_default();
    let early: HashSet<&str> = early.lines().collect();
    // Whether the pipeline with `key` is one asked for.
    let wanted = |key: &str| match &which {
        Which::Every => true,
        Which::Used => early.contains(key),
        Which::Keys(these) => these.contains(key),
    };
    let asked = keys.iter().filter(|k| wanted(k.as_str())).count();
    let before = keys.iter().filter(|k| wanted(k.as_str()) && done.contains(k.as_str())).count();
    // Those earlier runs drew with first, the others in no order (by key).
    let mut all: Vec<usize> = (0..keys.len())
        .filter(|&n| {
            let key = keys[n].as_str();
            (again || !done.contains(key)) && !bad.contains(key) && wanted(key)
        })
        .collect();
    all.sort_by_key(|&n| (!early.contains(keys[n].as_str()), &keys[n]));
    all.truncate(limit.unwrap_or(usize::MAX));
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let jobs = jobs.unwrap_or(cores * 2 / 3).max(1);
    println!(
        "{} pipelines known, {} made before ({fingerprint}, on {card}), {} bad; {} to make, {jobs} processes",
        keys.len(),
        done.len(),
        bad.len(),
        all.len()
    );
    let chunks: Vec<&[usize]> = all.chunks(AT_ONCE).collect();
    let next = AtomicUsize::new(0);
    let state = Mutex::new((Vec::<f64>::new(), 0usize, 0usize));
    let done_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&done_file)?);
    // (Read back by the runs: these are made beside the others, not before.)
    let made = Mutex::new(Vec::<usize>::new());
    let slow_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(dir.join("slow-pipelines.txt"))?);
    let bad_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&bad_file)?);
    // Set when a process was ended by a stop: no more are started.
    let halted = AtomicBool::new(false);
    // One a pipeline, made or ending its process: the line reaches the total.
    let progress = precompile::Progress::new("Pipelines", all.len(), all.len() as u64, PIPELINE_WINDOW);
    progress.watch(|| {
        std::thread::scope(|s| {
            for _ in 0..jobs.min(chunks.len()) {
                s.spawn(|| {
                    loop {
                        // a stop takes no new chunk; what is made is in the done list
                        if precompile::stopped() || halted.load(Ordering::Relaxed) {
                            break;
                        }
                        let Some(&chunk) = chunks.get(next.fetch_add(1, Ordering::Relaxed)) else { break };
                        let mut rest = chunk;
                        while !rest.is_empty() {
                            let (made, ended) = child(rest, |n, ms, there| {
                                if ms >= SLOW_MS {
                                    let _ = writeln!(lock(&slow_out), "\n{} {ms:.0}", keys[n]);
                                }
                                let mut state = lock(&state);
                                state.0.push(ms);
                                state.1 += usize::from(!there);
                                drop(state);
                                // One with no host pipeline was left out (a
                                // pipeline the run's switches leave out, such as
                                // the ray-tracing resolve without the structure
                                // builder) or refused: not done, so that a warm
                                // with other switches still makes it (upstream
                                // 5ed66db7). Shared: marked once the library has
                                // it (`fill_library`).
                                if there && shared {
                                    lock(&made).push(n);
                                } else if there {
                                    let _ = writeln!(lock(&done_out), "{fingerprint} {}", keys[n]);
                                }
                                progress.add(1);
                            });
                            rest = &rest[made.min(rest.len())..];
                            match (ended, rest.split_first()) {
                                (Some(Ended::Bad(why)), Some((&n, after))) => {
                                    // The one it was at.
                                    precompile::between(&format!("pipeline {n} {}: {why}", keys[n]));
                                    let _ = writeln!(lock(&bad_out), "{} fp={fingerprint} {why}", keys[n]);
                                    lock(&state).2 += 1;
                                    progress.add(1);
                                    rest = after;
                                }
                                // Ended by a stop: the pipeline it was at is not to
                                // blame and is not named; the rest wait for the next run.
                                (Some(Ended::Stopped), _) => {
                                    halted.store(true, Ordering::Relaxed);
                                    break;
                                }
                                _ => break,
                            }
                        }
                    }
                });
            }
        });
    });
    let (mut times, refused, crashed) = state.into_inner().unwrap_or_else(|e| e.into_inner());
    times.sort_by(f64::total_cmp);
    let at = |q: f64| times.get((times.len() as f64 * q) as usize).copied().unwrap_or(0.0);
    println!(
        "{} made in {:.0} s ({refused} have no host pipeline, {crashed} ended their process); ms each: median {:.1}, p90 {:.1}, p99 {:.1}, most {:.0}, sum {:.0} s",
        times.len(),
        began.elapsed().as_secs_f64(),
        at(0.5),
        at(0.9),
        at(0.99),
        times.last().copied().unwrap_or(0.0),
        times.iter().sum::<f64>() / 1e3
    );
    // Only after the workers are gone: this process is the library's one writer.
    if shared {
        let mut made = made.into_inner().unwrap_or_else(|e| e.into_inner());
        made.sort_unstable();
        if !made.is_empty() {
            fill_library(&dir, &keys, &fingerprint, &made, &done_out)?;
        }
    }
    Ok(Made {
        known: keys.len(),
        asked,
        before,
        // (`times` holds those without a host pipeline too)
        made: times.len().saturating_sub(refused),
        refused,
        crashed,
        stopped: precompile::stopped() || halted.into_inner(),
        seconds: began.elapsed().as_secs_f64(),
    })
}

/// The library's file in the pipelines folder (`pipeline/library.rs`).
const LIBRARY_FILE: &str = "host-pipelines.bin";

/// The folder that holds the library's file: `VICTORY_LIBRARY_DIR` when it names one (a
/// library shared by several cache folders, as proposed upstream in #1583), else the
/// pipelines folder. The done marks stay in the pipelines folder either way.
fn library_folder(pipelines: &Path, shared_dir: Option<std::ffi::OsString>) -> PathBuf {
    match shared_dir {
        Some(d) if !d.is_empty() => PathBuf::from(d),
        _ => pipelines.to_path_buf(),
    }
}

/// `VICTORY_WARM_SHARED=1`: `warm --used` stores what it makes in the host pipeline library
/// (`host-pipelines.bin`) and marks it done without the program's path (default: off).
fn shared_on() -> bool {
    std::env::var_os("VICTORY_WARM_SHARED").is_some_and(|v| v == "1")
}

/// What a warm's done marks are made under. `shared`: the translator, driver and samplers
/// (`base`) and the card, not the program; the word keeps these marks apart from the ones
/// that mean only "the driver's cache has it". Otherwise as it always was, with the
/// program (lowercased path), since the driver keeps what it makes by program and card.
fn mark_fingerprint(base: &str, program: &str, card: &str, shared: bool) -> String {
    let mut h = blake3::Hasher::new();
    h.update(base.as_bytes());
    if shared {
        h.update(b"shared-library");
    } else {
        h.update(program.as_bytes());
    }
    h.update(card.as_bytes());
    h.finalize().to_hex()[..16].to_owned()
}

/// Makes the host pipelines of `made` (the workers' driver cache has them) in this process,
/// so that each is stored in the game's host pipeline library, and saves it. Each is marked
/// done after a save that has it, so an interrupted pass keeps its marks true.
fn fill_library(dir: &Path, keys: &[String], fingerprint: &str, made: &[usize], done_out: &Mutex<std::fs::File>) -> Result<()> {
    /// Threads making at once (`VICTORY_WARM_LIBRARY_THREADS`, 1 to 16).
    const THREADS: usize = 8;
    /// Saved (and marked) again after this many pipelines (each save is the whole file).
    const SAVE_EVERY: usize = 1000;
    let began = Instant::now();
    let cfg = victory_core::Config::load()?;
    known::use_library(cfg.cache_subdir("shaders")?);
    let threads = std::env::var("VICTORY_WARM_LIBRARY_THREADS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(THREADS)
        .clamp(1, 16);
    let (count, stored) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let pending = Mutex::new(Vec::<usize>::new());
    let flush = || {
        // Taken before the save: everything in the list was stored before it was put there.
        let taken = std::mem::take(&mut *lock(&pending));
        known::keep_library();
        let mut out = lock(done_out);
        for n in taken {
            let _ = writeln!(out, "{fingerprint} {}", keys[n]);
        }
    };
    println!("host pipeline library: making {} pipelines on {threads} threads", made.len());
    std::thread::scope(|s| {
        for t in 0..threads {
            let these: Vec<usize> = made.iter().copied().skip(t).step_by(threads).collect();
            let (count, stored, pending, flush) = (&count, &stored, &pending, &flush);
            s.spawn(move || {
                let mut last = None;
                known::make(dir, &these, |n, came| match came {
                    // Before a pipeline: on unless a stop was asked for.
                    None => {
                        last = Some(n);
                        !precompile::stopped()
                    }
                    Some((_, there)) => {
                        if there && last == Some(n) {
                            stored.fetch_add(1, Ordering::Relaxed);
                            lock(pending).push(n);
                        }
                        let c = count.fetch_add(1, Ordering::Relaxed) + 1;
                        if c.is_multiple_of(250) {
                            println!("{c} of {} in the library, {:.0} s", made.len(), began.elapsed().as_secs_f64());
                        }
                        if c.is_multiple_of(SAVE_EVERY) {
                            flush();
                        }
                        true
                    }
                });
            });
        }
    });
    flush();
    println!(
        "host pipeline library: {} of {} stored and marked, {:.0} s",
        stored.load(Ordering::Relaxed),
        made.len(),
        began.elapsed().as_secs_f64()
    );
    Ok(())
}

fn library_workers(jobs: Option<usize>, pipelines: usize) -> usize {
    let requested = jobs.unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get()) * 2 / 3);
    requested.max(1).min(pipelines)
}

/// `victory preload`'s last step: the pipelines a run makes while it loads
/// (the early list) and those that take a second or more, made again in this
/// process and stored in the host pipeline library the runs load at their
/// start. `run` made them in processes of their own first, so the driver has
/// them and they come quickly; those that ended a process are left out. Not
/// all the known ones: one process holding the compiler's memory for 88,000
/// pipelines is what `AT_ONCE` keeps `run` from. A stop ends it between
/// pipelines, and what was stored is written out once a `KEEP_EVERY` and at
/// the end, so a stop keeps it. How many were stored, of how many asked.
///
/// The library's save writes the slow list back from its first reading:
/// nothing in this process may read that list (through the library) before
/// `run` has ended, or the lines `run` added would be written over.
pub(crate) fn into_library(jobs: Option<usize>) -> Result<(usize, usize)> {
    let dir = folder()?;
    let cfg = victory_core::Config::load()?;
    known::use_library(cfg.cache_subdir("shaders")?);
    let keys = known::keys(&dir);
    let read = |file: &str| std::fs::read_to_string(dir.join(file)).unwrap_or_default();
    let (bad, early) = (read("warm-bad.txt"), read("early-pipelines.txt"));
    // As `run` took them: one that ended a process for another translator,
    // driver or card was tried again there.
    let bad = bad_keys(&bad, &fingerprint().0);
    let early: HashSet<&str> = early.lines().collect();
    let drawn = drawn_with(&dir);
    let mut all: Vec<usize> = (0..keys.len())
        .filter(|&n| {
            let key = keys[n].as_str();
            !bad.contains(key) && drawn.contains(key)
        })
        .collect();
    all.sort_by_key(|&n| (!early.contains(keys[n].as_str()), &keys[n]));
    let threads = library_workers(jobs, all.len());
    println!("into the pipeline library: {} pipelines (loading and slow ones), {threads} threads", all.len());
    let began = Instant::now();
    let made = AtomicUsize::new(0);
    // When the library was last written out, in milliseconds since `began`.
    let kept = AtomicU64::new(0);
    // One save at a time: the library is written through one fixed temporary file.
    let saving = AtomicBool::new(false);
    let progress = precompile::Progress::new("Library", all.len(), all.len() as u64, PIPELINE_WINDOW);
    progress.watch(|| {
        std::thread::scope(|s| {
            for t in 0..threads {
                let these: Vec<usize> = all.iter().copied().skip(t).step_by(threads).collect();
                let (made, kept, saving, progress, dir, began) = (&made, &kept, &saving, &progress, &dir, &began);
                s.spawn(move || {
                    known::make(dir, &these, |_, came| {
                        // before a pipeline: on unless a stop was asked for
                        let Some((_, there)) = came else { return !precompile::stopped() };
                        made.fetch_add(usize::from(there), Ordering::Relaxed);
                        progress.add(1);
                        // what is stored so far written out once a minute, by
                        // whichever thread gets there (another one saving: the next time)
                        let since = |at: u64| (began.elapsed().as_millis() as u64).saturating_sub(at);
                        if since(kept.load(Ordering::Relaxed)) >= KEEP_EVERY.as_millis() as u64
                            && !saving.swap(true, Ordering::AcqRel)
                        {
                            known::keep_library();
                            // the minute counts from the end of the save, which can take a while
                            kept.store(began.elapsed().as_millis() as u64, Ordering::Relaxed);
                            saving.store(false, Ordering::Release);
                        }
                        true
                    });
                });
            }
        });
    });
    known::keep_library();
    let made = made.into_inner();
    println!("{} of {} in the pipeline library in {:.0} s", made, all.len(), began.elapsed().as_secs_f64());
    Ok((made, all.len()))
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// How a process that made pipelines ended, when not well.
#[derive(Debug, PartialEq)]
enum Ended {
    /// By a stop (Ctrl+C, a closed console, or a stop this program asked
    /// for): the pipeline it was at is not to blame.
    Stopped,
    /// It crashed, or hung, at the pipeline it was at; why.
    Bad(String),
}

/// How a process ended, from its exit status (`None`: not told), whether the
/// watchdog ended it for hanging and whether a stop was asked for: `None`
/// when it ended well.
fn ended(code: Option<i32>, hung: bool, stopped: bool) -> Option<Ended> {
    if code == Some(0) {
        return None;
    }
    // A stop first: a process it ended is no sign of a bad pipeline.
    if stopped || code == Some(CONTROL_C_EXIT) {
        return Some(Ended::Stopped);
    }
    if hung {
        return Some(Ended::Bad(format!("hung for {} s", LONGEST.as_secs())));
    }
    // (as Windows' exit codes are written: an NTSTATUS in hex)
    Some(Ended::Bad(match code {
        Some(c) if c < 0 => format!("exit code: {:#x}", c as u32),
        Some(c) => format!("exit code: {c}"),
        None => "no exit status".to_owned(),
    }))
}

/// Has a process make `these`; how many it made, and how it ended if not well.
fn child(these: &[usize], mut each: impl FnMut(usize, f64, bool)) -> (usize, Option<Ended>) {
    let list: Vec<String> = these.iter().map(usize::to_string).collect();
    let spawned = std::env::current_exe().and_then(|exe| {
        use std::os::windows::process::CommandExt;
        const IDLE_PRIORITY_CLASS: u32 = 0x40;
        Command::new(exe)
            .args(["warm", "--these", &list.join(",")])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(IDLE_PRIORITY_CLASS)
            .spawn()
    });
    let Ok(mut process) = spawned else { return (these.len(), None) };
    let Some(out) = process.stdout.take() else { return (these.len(), None) };
    let process = Mutex::new(process);
    let (heard, over) = (Mutex::new(Instant::now()), AtomicBool::new(false));
    let hung = AtomicBool::new(false);
    let mut made = 0;
    std::thread::scope(|s| {
        s.spawn(|| {
            while !over.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(500));
                // A stop: Ctrl+C reached it too, but a stop must not wait on
                // a pipeline that takes minutes.
                if precompile::stopped() {
                    let _ = lock(&process).kill();
                    return;
                }
                if lock(&heard).elapsed() > LONGEST {
                    hung.store(true, Ordering::Relaxed);
                    let _ = lock(&process).kill();
                    return;
                }
            }
        });
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            *lock(&heard) = Instant::now();
            let mut words = line.split(' ');
            if words.next() == Some("made")
                && let (Some(n), Some(ms), Some(there)) = (words.next(), words.next(), words.next())
                && let (Ok(n), Ok(ms)) = (n.parse(), ms.parse())
            {
                made += 1;
                each(n, ms, there == "1");
            }
        }
        over.store(true, Ordering::Relaxed);
    });
    let status = lock(&process).wait();
    let code = status.ok().and_then(|s| s.code());
    match ended(code, hung.load(Ordering::Relaxed), precompile::stopped()) {
        None => (these.len(), None),
        end => (made, end),
    }
}

/// What such a process does.
fn make(dir: &Path, these: &str) -> Result<()> {
    let these: Vec<usize> = these.split(',').map(|n| n.parse().context("--these")).collect::<Result<_>>()?;
    let cfg = victory_core::Config::load()?;
    victory_hle::known_pipelines::use_translations(cfg.cache_subdir("shaders")?);
    let mut out = std::io::stdout();
    known::make(dir, &these, |n, came| {
        let told = match came {
            None => writeln!(out, "at {n}"),
            Some((ms, there)) => writeln!(out, "made {n} {ms:.2} {}", u8::from(there)),
        };
        if told.and_then(|()| out.flush()).is_err() {
            // Whoever asked is gone.
            std::process::exit(1);
        }
        // (a stop reaches this process as Ctrl+C, or its parent ends it)
        true
    });
    // Without what a run's end does (nothing to save, the host's threads).
    let _ = out.flush();
    std::process::exit(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only a process that crashed or hung names its pipeline as bad: one
    /// ended by Ctrl+C, a closed console or a stop does not.
    #[test]
    fn a_stop_is_no_crash() {
        assert_eq!(ended(Some(0), false, false), None);
        // well, even with a stop asked for meanwhile
        assert_eq!(ended(Some(0), false, true), None);
        // what Windows gives a process Ctrl+C ended
        assert_eq!(ended(Some(0xC000_013A_u32 as i32), false, false), Some(Ended::Stopped));
        // ended by this program for a stop (a kill gives 1)
        assert_eq!(ended(Some(1), false, true), Some(Ended::Stopped));
        assert_eq!(ended(Some(1), true, true), Some(Ended::Stopped));
        // the watchdog's kill for a hang
        assert_eq!(ended(Some(1), true, false), Some(Ended::Bad(format!("hung for {} s", LONGEST.as_secs()))));
        // a crash, a kill by someone else, a plain failure
        assert_eq!(ended(Some(0xC000_0005_u32 as i32), false, false), Some(Ended::Bad("exit code: 0xc0000005".to_owned())));
        assert_eq!(ended(Some(1), false, false), Some(Ended::Bad("exit code: 1".to_owned())));
        assert_eq!(ended(None, false, false), Some(Ended::Bad("no exit status".to_owned())));
    }

    /// The pipelines earlier runs drew with: both lists, as the runs write them.
    #[test]
    fn drawn_with_reads_both_lists() {
        let dir = std::env::temp_dir().join(format!("victory-drawn-with-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a folder");
        std::fs::write(dir.join("early-pipelines.txt"), "aa\nbb\n\n").expect("the early list");
        std::fs::write(dir.join("slow-pipelines.txt"), "\ncc 1200\nbb 3000\n\ndd 1000").expect("the slow list");
        let drawn = drawn_with(&dir);
        let mut keys: Vec<&str> = drawn.iter().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["aa", "bb", "cc", "dd"]);
        // no lists: none
        let _ = std::fs::remove_dir_all(&dir);
        assert!(drawn_with(&dir).is_empty());
    }

    /// A pipeline that ended a process stays out under the fingerprint it did
    /// so under, and is tried again under another; lines without one stay out
    /// whatever the fingerprint, and those with the fingerprint first are read.
    #[test]
    fn the_quarantine_follows_the_fingerprint_and_keeps_older_lines() {
        let [current, stale, legacy, first] = ['1', '2', '3', '4'].map(|c| c.to_string().repeat(32));
        let fp = "1234567890abcdef";
        let other = "ffffffffffffffff";
        let listed = format!(
            "# not a key\n\n{current} fp={fp} timed out\n{stale} fp={other} ended the process\n{legacy} timed out\n{fp} {first}\n"
        );
        assert_eq!(bad_keys(&listed, fp), HashSet::from([current.as_str(), legacy.as_str(), first.as_str()]));
        assert_eq!(bad_keys(&listed, other), HashSet::from([stale.as_str(), legacy.as_str()]));
        // A fingerprint is compared without case; a word that is not one is a reason.
        assert!(bad_keys(&format!("{current} fp=1234567890ABCDEF x"), fp).contains(current.as_str()));
        assert!(bad_keys(&format!("{current} fp=nothex x"), other).contains(current.as_str()));
    }

    #[test]
    fn library_workers_each_have_a_pipeline() {
        assert_eq!(library_workers(Some(64), 0), 0);
        assert_eq!(library_workers(Some(64), 3), 3);
        assert_eq!(library_workers(Some(2), 9), 2);
        assert_eq!(library_workers(Some(0), 1), 1);
    }

    #[test]
    fn used_list_ignores_empty_lines() {
        assert!(!super::used_list_has_pipelines(""));
        assert!(!super::used_list_has_pipelines("  \n\t\n"));
        assert!(super::used_list_has_pipelines("0123456789abcdef\n"));
        assert!(super::used_list_has_pipelines("\n  \n0123456789abcdef"));
    }

    use std::path::Path;

    #[test]
    fn library_folder_follows_a_shared_folder_when_named() {
        let here = Path::new("pipelines");
        assert_eq!(library_folder(here, None), here);
        assert_eq!(library_folder(here, Some("".into())), here);
        assert_eq!(library_folder(here, Some("shared".into())), Path::new("shared"));
    }

    #[test]
    fn shared_mark_ignores_the_program() {
        let a = mark_fingerprint("base", r"e:\a\target\diag\victory.exe", "card", true);
        let b = mark_fingerprint("base", r"e:\b\target\diag\victory.exe", "card", true);
        assert_eq!(a, b);
    }

    #[test]
    fn shared_mark_follows_translator_driver_and_card() {
        let a = mark_fingerprint("base", "p", "card", true);
        assert_ne!(a, mark_fingerprint("base2", "p", "card", true), "translator, driver, samplers");
        assert_ne!(a, mark_fingerprint("base", "p", "card2", true), "card");
    }

    #[test]
    fn default_mark_keeps_the_program_and_its_old_value() {
        let a = mark_fingerprint("base", r"e:\a\victory.exe", "card", false);
        assert_ne!(a, mark_fingerprint("base", r"e:\b\victory.exe", "card", false));
        // The value as it was made before VICTORY_WARM_SHARED existed.
        let mut h = blake3::Hasher::new();
        h.update(b"base");
        h.update(r"e:\a\victory.exe".as_bytes());
        h.update(b"card");
        assert_eq!(a, h.finalize().to_hex()[..16].to_owned());
    }

    #[test]
    fn shared_and_default_marks_differ() {
        assert_ne!(mark_fingerprint("base", "p", "card", true), mark_fingerprint("base", "p", "card", false));
    }
}
