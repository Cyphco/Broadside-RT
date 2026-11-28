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

pub(crate) fn run(jobs: Option<usize>, limit: Option<usize>, again: bool, which: Which<'_>, these: Option<String>) -> Result<Made> {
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
    // The driver keeps what is made here by program path: made by another copy of
    // this program, a pipeline is not made for this one.
    let fingerprint = {
        let program = std::env::current_exe().map(|p| p.to_string_lossy().to_lowercase()).unwrap_or_default();
        let mut h = blake3::Hasher::new();
        h.update(known::fingerprint().as_bytes());
        h.update(program.as_bytes());
        h.finalize().to_hex()[..16].to_owned()
    };
    let done_file = dir.join("warm-done.txt");
    let bad_file = dir.join("warm-bad.txt");
    let keys = known::keys(&dir);
    let listed = std::fs::read_to_string(&done_file).unwrap_or_default();
    let mut done: HashSet<&str> = HashSet::new();
    for line in listed.lines() {
        if let Some((of, key)) = line.split_once(' ')
            && of == fingerprint
        {
            done.insert(key);
        }
    }
    let bad = std::fs::read_to_string(&bad_file).unwrap_or_default();
    let bad: HashSet<&str> = bad.lines().filter_map(|l| l.split(' ').next()).collect();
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
        "{} pipelines known, {} made before ({fingerprint}), {} bad; {} to make, {jobs} processes",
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
                                let _ = writeln!(lock(&done_out), "{fingerprint} {}", keys[n]);
                                progress.add(1);
                            });
                            rest = &rest[made.min(rest.len())..];
                            match (ended, rest.split_first()) {
                                (Some(Ended::Bad(why)), Some((&n, after))) => {
                                    // The one it was at.
                                    precompile::between(&format!("pipeline {n} {}: {why}", keys[n]));
                                    let _ = writeln!(lock(&bad_out), "{} {why}", keys[n]);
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
    let bad: HashSet<&str> = bad.lines().filter_map(|l| l.split(' ').next()).collect();
    let early: HashSet<&str> = early.lines().collect();
    let drawn = drawn_with(&dir);
    let mut all: Vec<usize> = (0..keys.len())
        .filter(|&n| {
            let key = keys[n].as_str();
            !bad.contains(key) && drawn.contains(key)
        })
        .collect();
    all.sort_by_key(|&n| (!early.contains(keys[n].as_str()), &keys[n]));
    let threads = jobs.unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get()) * 2 / 3).max(1);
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
}
