//! `victory play`, and `victory` started with no command at all (a double
//! click): the title with the settings this fork plays with, so that the
//! program alone, put beside the title's `game_scarlett_master.exe`, is all
//! there is to start. What `scripts\play-foxhound.ps1` does, built in.
//!
//! Nothing is written beside the program or into the title's folder: the
//! settings the F1 menu saves (`victory-settings.txt`), the logs and NVIDIA's
//! files are kept under `%LOCALAPPDATA%\victory`, where the caches and the
//! saves already are.
//!
//! A start's settings come from three places, a later one over an earlier:
//! the options, what the F1 menu saved, `--set`. A restart from the menu
//! (its "SAVE AND RESTART", the warm-up start) is given the first start's
//! options and `--set` switches again ([`carried`]) and reads the menu's file
//! last instead: what was changed in F1 during the run is what applies. A
//! line the file already held at the first start, and `--set` went over
//! there, is handed on too (`--menu-had`) and still loses to `--set`.
//!
//! NVIDIA's DLSS and frame generation files are NVIDIA's and are not part of
//! this program. Where they are missing, the first start asks once whether to
//! fetch them from NVIDIA's own GitHub (`victory get-dlss` does it later);
//! without them the title runs with its own upscaling.
//!
//! DLSS Ray Reconstruction's two files (`sl.dlss_d.dll`, `nvngx_dlssd.dll`,
//! 46 MB) are NVIDIA's as well and come the same way, only where it is turned
//! on (`--ray-reconstruction`, or RAY RECONSTRUCTION in F1): the next start
//! fetches them with no question, into the folder `get-dlss` fills and no
//! other. Without them DLSS Super Resolution runs in its place.
//!
//! AMD's FSR 3 frame generation files are AMD's, likewise: on a card without
//! DLSS Frame Generation (or with FSR 3 chosen in F1) the first start asks
//! once whether to fetch them from AMD's own GitHub (`victory get-fsr`).
//!
//! The one thing that goes beside the program: on a PC whose Direct3D 12 runs
//! no shader model 6.6 (Windows 10's own stops at 6.5), Microsoft's newer
//! runtime, `D3D12\D3D12Core.dll` from Microsoft's NuGet package, after asking
//! (`victory get-d3d12`). Windows loads it only from there (main.rs).
//!
//! MFG Unlocker, someone else's mod that unlocks DLSS Frame Generation on RTX
//! 20 and 30 cards, is an option (F1, MFG UNLOCKER; off by default, asked once
//! on such a card): on, it is fetched from its author's GitHub release into
//! `%LOCALAPPDATA%\victory\mfg-unlocker` and loaded by this program at the
//! start (`victory get-mfg` fetches it by hand). It writes its own logs and
//! settings beside the program.

use std::collections::BTreeMap;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// The title's executable, looked for beside this program.
const GAME: &str = "game_scarlett_master.exe";

/// `scripts\get-nvidia-sdks.ps1`, run by Windows PowerShell.
const FETCH: &str = include_str!("../../../scripts/get-nvidia-sdks.ps1");

/// `scripts\get-amd-fsr.ps1`, run by Windows PowerShell.
const FETCH_FSR: &str = include_str!("../../../scripts/get-amd-fsr.ps1");

/// `scripts\get-d3d12.ps1`, run by Windows PowerShell.
const FETCH_D3D12: &str = include_str!("../../../scripts/get-d3d12.ps1");

/// The two AMD files FSR 3 frame generation loads.
const FSR_FILES: [&str; 2] = ["amd_fidelityfx_loader_dx12.dll", "amd_fidelityfx_framegeneration_dx12.dll"];

/// The two NVIDIA files DLSS Ray Reconstruction loads beside DLSS's own:
/// Streamline's plugin and the model.
const RR_FILES: [&str; 2] = ["sl.dlss_d.dll", "nvngx_dlssd.dll"];

/// The settings the title is started with (`scripts\play-foxhound.ps1` has
/// the same, with what each is for).
const SETTINGS: &[(&str, &str)] = &[
    // Submission and copy machinery
    ("VICTORY_THIN", "1"),
    ("VICTORY_JOIN_PARTS", "8"),
    ("VICTORY_RELAY", "2"),
    ("VICTORY_RELAY_COPY", "1"),
    ("VICTORY_WIDE_BACK", "1"),
    ("VICTORY_CARD_REHASH_RUNS", "1"),
    ("VICTORY_JOIN_COPIES", "1"),
    ("VICTORY_CARD_STEPS", "2"),
    ("VICTORY_CARD_AWAKE", "1"),
    ("VICTORY_CARD_BUFFERS_MIN_KB", "64"),
    ("VICTORY_INDIRECT_WINDOW", "1"),
    ("VICTORY_INDIRECT_BATCH", "2"),
    ("VICTORY_UPLOAD_AHEAD", "1"),
    ("VICTORY_SHOW_AFTER", "1"),
    ("VICTORY_MAP_THREADS", "1"),
    // A frame's texture passes within 8 ms together; helpers woken at each submission's start
    // (foxhound 0.2.0-pre.4, from its PR #13; its launcher sets 8 and 1)
    ("VICTORY_TEXSPK_PASS_MS", "8"),
    ("VICTORY_PASSES_HOT", "1"),
    // The layer's threads a frame waits for, above normal priority (foxhound: cutscene worst second 74.8 -> 63.8 ms)
    ("VICTORY_HELPER_PRIORITY", "1"),
    // Shader writes into big write-combined copies stay on the card
    ("VICTORY_WC_NO_BACK", "1"),
    ("VICTORY_WC_NO_BACK_MIN_KB", "1024"),
    // The title's page-mapping copies kept without Windows views
    ("VICTORY_SOFT_VIEWS", "copies"),
    // Textures
    ("VICTORY_TEXTURE_POOL", "1"),
    ("VICTORY_RIPE_BLOCKS", "0"),
    ("VICTORY_TEXTURE_NO_WAIT", "1"),
    ("VICTORY_TEXTURE_CATCHUP", "0"),
    ("VICTORY_TEXTURE_STAGE_MS", "16"),
    ("VICTORY_LEVELS_ON_DEMAND", "0"),
    ("VICTORY_PRELUDE_UPLOADS", "1"),
    ("VICTORY_SHOW_NEW_LATER", "1"),
    ("VICTORY_POOL_SMALL", "0"),
    ("VICTORY_TABLED_REREAD", "1"),
    ("VICTORY_QUEUE_HOST_TEXTURES", "0"),
    // Descriptor heaps' records
    ("VICTORY_HEAP_SYNC_FIRST", "1"),
    ("VICTORY_SYNC_IN_PLACE", "1"),
    ("VICTORY_SPANS_QUICK", "1"),
    ("VICTORY_SYNC_FINE", "1"),
    ("VICTORY_HEAP_SYNC_AT_SUBMIT", "1"),
    // Light without the title's ray tracing
    ("VICTORY_AMBIENT", "0.8"),
    ("VICTORY_AMBIENT_AIR", "1.5"),
    ("VICTORY_AMBIENT_SPECULAR", "1"),
    // Pixel programs keep the console's early depth test
    ("VICTORY_EARLY_DEPTH", "1"),
    // Left out: the decal heap's defragmentation and the heat-haze pass
    ("VICTORY_LEAVE_OUT", "02384a60fda6f2d0,731a39171b568298"),
    // Pipelines the title makes are written down, for `victory warm`
    ("VICTORY_PIPELINE_BOOK", "1"),
];

/// Path settings a start keeps from its surroundings (`VICTORY_HOME`, the
/// folder for everything of ours, among them); every other `VICTORY_...`
/// variable is cleared before the settings are put in (a restart from the
/// menu inherits the last run's).
///
/// `VICTORY_ADAPTER` is read again after the clearing too: the card the host
/// device is made on, in the game and in the restart the F1 menu or the
/// warm-up starts (which inherits this environment). Cleared, a named card
/// was passed over for the one with the most memory (upstream PR 511 by Sorcky1).
const KEPT: &[&str] = &[
    "VICTORY_ADAPTER",
    "VICTORY_CONFIG",
    "VICTORY_GAME_DIR",
    // The cache and data folders are worked out from it after `prepare`
    // (victory-core's `default_dir`, when run.rs loads its `Config`). Cleared
    // here, only the settings, logs and downloads followed it: saves and
    // caches stayed under `%LOCALAPPDATA%`, and a restart from the menu, which
    // inherits this process's environment, read another settings file and
    // another warm-up mark.
    "VICTORY_HOME",
    "VICTORY_CACHE_DIR",
    "VICTORY_DATA_DIR",
    "VICTORY_STREAMLINE_DIR",
    "VICTORY_FIDELITYFX_DIR",
    "VICTORY_LOG",
];

/// A switch `prepare` clears: ours and not kept. Windows' variable names
/// are not case sensitive, but `vars_os` gives them as they were stored, so
/// a kept name is compared without case.
fn stale_switch(name: &str) -> bool {
    name.starts_with("VICTORY_") && !KEPT.iter().any(|kept| name.eq_ignore_ascii_case(kept))
}

const FG_TYPES: [&str; 3] = ["auto", "dlss", "fsr"];

/// The options' defaults, named once: the options' declarations and the
/// tests read the same values.
const DEFAULT_RES: &str = "1440";
const DEFAULT_DLSS: &str = "quality";
const DEFAULT_FG_TYPE: &str = "auto";
const DEFAULT_FPS: u32 = 1000;

const RESOLUTIONS: [&str; 5] = ["1440", "1080to1440", "4k", "wide", "ultrawide"];
const DLSS_MODES: [&str; 5] = ["off", "dlaa", "quality", "balanced", "performance"];

#[derive(clap::Args, Clone, Debug)]
pub(crate) struct Play {
    /// The title's executable. Without it: `game_scarlett_master.exe` beside
    /// this program, else in the current folder.
    exe: Option<PathBuf>,
    /// The Series S profile (1280x720 inside: faster, softer).
    #[arg(long)]
    series_s: bool,
    /// 1440: output and scene 2560x1440; 1080to1440: scene 1920x1080
    /// upscaled by the title; 4k: the stock 3840x2160 output; wide: the Series X
    /// output and scene made for 5120x1440 (32:9), the interface kept 16:9 in the
    /// middle (VICTORY_DISPLAY_WIDE; another size, 1440 high: --set VICTORY_DISPLAY_WIDE=3840x1440
    /// with --res 1440); ultrawide: the same at 3440x1440 (21:9).
    #[arg(long, default_value = DEFAULT_RES, value_parser = RESOLUTIONS)]
    res: String,
    /// DLSS in place of the title's upscaling (needs NVIDIA's files).
    #[arg(long, default_value = DEFAULT_DLSS, value_parser = DLSS_MODES)]
    dlss: String,
    /// DLSS Ray Reconstruction in place of DLSS Super Resolution (needs DLSS
    /// on). NVIDIA's two files for it are downloaded at the first start
    /// (46 MB); where it cannot run, Super Resolution does.
    #[arg(long)]
    ray_reconstruction: bool,
    /// DLSS frame generation on from the start: frames shown for each one
    /// rendered, 2 to 6. Without it, it is ready and the F1 menu switches it.
    #[arg(long, value_parser = clap::value_parser!(u32).range(2..=6))]
    framegen: Option<u32>,
    /// Frame generation not made ready at the start.
    #[arg(long)]
    no_framegen_ready: bool,
    /// Which frame generation: auto (DLSS frame generation where the card has
    /// it, RTX 40 and later, else AMD FSR 3), dlss, or fsr (2X at most). FSR 3
    /// needs AMD's FidelityFX DLLs (`VICTORY_FIDELITYFX_DIR`, else a
    /// `fidelityfx` folder beside this program) and, on Series X, DLSS.
    #[arg(long, default_value = DEFAULT_FG_TYPE, value_parser = FG_TYPES)]
    fg_type: String,
    /// Frames a second at most (30: the title's own rate; 1000: no cap).
    #[arg(long, default_value_t = DEFAULT_FPS, value_parser = clap::value_parser!(u32).range(1..=1000))]
    fps: u32,
    /// HDR10 output (VICTORY_HDR=1). Turn Windows HDR on for the display
    /// first; without it the start stays SDR and says so.
    #[arg(long)]
    hdr: bool,
    /// HDR paper white in nits, 80 to 1000 (VICTORY_HDR_WHITE; without it
    /// 203): where the interface, the F1/F3 text and any SDR picture sit.
    #[arg(long, value_parser = clap::value_parser!(u32).range(80..=1000))]
    hdr_white: Option<u32>,
    /// Add or override a switch, as often as needed: `--set VICTORY_X=1`.
    #[arg(long = "set", value_name = "NAME=VALUE")]
    more: Vec<String>,
    /// Make every shader before the title starts (`victory preload`, as the
    /// F1 menu's "PRELOAD SHADERS" does): a while, maybe long.
    #[arg(long)]
    pub(crate) preload: bool,
    /// Set only by the line the F1 menu starts the game again with
    /// ([`carried`]): what the menu saved then goes over the `--set` switches,
    /// which are the first start's, handed on.
    #[arg(long, hide = true)]
    restarted: bool,
    /// Set only by the restart's line too ([`carried`]): the menu's lines,
    /// `NAME=value`, that `--set` went over at the first start ([`lost_to_set`]).
    /// Still in the file as they were, they lose to `--set` at the restart.
    #[arg(long, hide = true, value_name = "NAME=VALUE")]
    menu_had: Vec<String>,
}

/// What a preload is, said before it begins.
pub(crate) fn explain_preload() {
    println!();
    println!("Preloading shaders: every shader of the title is translated, then the pipelines the game");
    println!("made in earlier runs are built, and those it needs while loading are stored where it loads");
    println!("them from at the start, so it does not stop to make them while you play.");
    println!("This takes a while, and possibly a long time, depending on your hardware (CPU above all).");
    println!("What is done is kept: stopped (close this window), the next preload goes on from there.");
    println!("A later update of this build, or a new graphics driver, may need a new preload.");
    println!();
}

/// Runs `victory preload` over the title's folder with this start's settings
/// (the translations depend on them), then lets the start go on, whatever came of it.
pub(crate) fn preload(exe: &Path) {
    let folder = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    let began = std::time::Instant::now();
    let done = std::env::current_exe().and_then(|program| {
        std::process::Command::new(program)
            .arg("preload")
            .arg(&folder)
            // Its own lines in this window; the start's log is the title's.
            .env_remove("VICTORY_LOG_FILE")
            .status()
    });
    let minutes = began.elapsed().as_secs_f64() / 60.0;
    match done {
        Ok(s) if s.success() => println!("Shaders preloaded in {minutes:.1} min. Starting the game."),
        Ok(s) => println!("The preload stopped ({s}) after {minutes:.1} min; what it did is kept. Starting the game."),
        Err(e) => println!("The preload did not start ({e}). Starting the game."),
    }
}

/// `%LOCALAPPDATA%\victory`, or the folder `VICTORY_HOME` names.
fn home() -> Result<PathBuf> {
    if let Some(home) = victory_core::config::home_override() {
        return Ok(home);
    }
    let base = std::env::var_os("LOCALAPPDATA").context("no %LOCALAPPDATA% to keep settings and logs in")?;
    Ok(PathBuf::from(base).join("victory"))
}

/// Where `victory get-dlss` puts NVIDIA's files.
fn nvidia_home() -> Result<PathBuf> {
    Ok(home()?.join("nvidia-sdk"))
}

fn has_streamline(dir: &Path) -> bool {
    dir.join("sl.interposer.dll").is_file()
}

/// Whether both of Ray Reconstruction's files are in `dir` (one alone loads nothing).
fn has_rr(dir: &Path) -> bool {
    RR_FILES.iter().all(|f| dir.join(f).is_file())
}

/// Whether two paths name one folder, however each is spelled (a folder
/// that is not there is compared by its spelling).
fn same_folder(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// The folder with NVIDIA's files: the one `VICTORY_STREAMLINE_DIR` names,
/// where `get-dlss` puts them, or beside this program (a repository's
/// `nvidia-sdk`, or the files themselves).
fn streamline_dir(here: &Path) -> Option<PathBuf> {
    let named = std::env::var_os("VICTORY_STREAMLINE_DIR").filter(|v| !v.is_empty()).map(PathBuf::from);
    let ours = nvidia_home().ok().map(|d| d.join("Streamline").join("bin").join("x64"));
    let beside = [here.join("nvidia-sdk").join("Streamline").join("bin").join("x64"), here.to_path_buf()];
    named.into_iter().chain(ours).chain(beside).find(|d| has_streamline(d))
}

/// Where `victory get-fsr` puts AMD's files.
fn amd_home() -> Result<PathBuf> {
    Ok(home()?.join("amd-fidelityfx"))
}

fn has_fsr(dir: &Path) -> bool {
    FSR_FILES.iter().all(|f| dir.join(f).is_file())
}

/// The folder with AMD's FSR 3 files: the one `VICTORY_FIDELITYFX_DIR` names,
/// where `get-fsr` puts them, or beside this program (a `fidelityfx` folder,
/// a repository's `amd-sdk`, or the files themselves).
fn fidelityfx_dir(here: &Path) -> Option<PathBuf> {
    let named = std::env::var_os("VICTORY_FIDELITYFX_DIR").filter(|v| !v.is_empty()).map(PathBuf::from);
    let ours = amd_home().ok();
    let beside = [here.join("fidelityfx"), here.join("amd-sdk").join("FidelityFX").join("bin"), here.to_path_buf()];
    named.into_iter().chain(ours).chain(beside).find(|d| has_fsr(d))
}

/// The lines `NAME=value` of the menu's file.
fn parse_menu(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .filter(|(k, _)| {
            k.starts_with("VICTORY_") && k.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        })
        .collect()
}

/// `text` as one single-quoted string of the Windows PowerShell line the F1
/// menu starts the game again with (menu.rs, `restart`): every quote in it
/// doubled. PowerShell ends such a string at a typographic single quote as it
/// does at the plain one: with only `'` doubled, a value holding U+2019 left
/// "The string is missing the terminator" in place of a restart (tried with
/// Windows PowerShell 5.1, 2026-11-27).
fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('\'');
    for c in text.chars() {
        // (U+2018 to U+201B: the four PowerShell reads as `'`.)
        if matches!(c, '\'' | '\u{2018}'..='\u{201B}') {
            out.push(c);
        }
        out.push(c);
    }
    out.push('\'');
    out
}

/// Why a restart from the F1 menu is not given a `--set` entry again, or
/// `None`: it is ([`carried`]). Each rule but the warm-up's was tried with
/// Windows PowerShell 5.1 and a program that prints its arguments.
fn left_behind(entry: &str) -> Option<&'static str> {
    // Nothing `settings` applies. An empty one has to stay out: PowerShell drops an empty
    // argument, and its `--set` then took the next `--set` as its value.
    let Some((name, value)) = entry.split_once('=') else {
        return Some("it has no NAME=VALUE and sets nothing");
    };
    // The restarted start would read it as an option of its own and end there.
    if entry.starts_with('-') {
        return Some("it begins with a dash");
    }
    // Carried, every restarted game would play its seconds and restart again. Whatever the
    // menu does not take for seconds (0: no warm-up start at all) is carried.
    if name.trim() == "VICTORY_WARMUP_RESTART" && value.trim().parse::<u64>().is_ok_and(|seconds| seconds > 0) {
        return Some("the restarted game would restart again");
    }
    // Windows PowerShell 5.1 puts an argument with a space between double quotes and escapes
    // nothing in it: a double quote inside it, or a backslash at its end, joins it with the
    // arguments after it (a folder with a space and a backslash at its end came out as one
    // argument with the next `--set`). A line break ends the line.
    if entry.contains('"') || entry.ends_with('\\') || entry.chars().any(char::is_control) {
        return Some("Windows PowerShell cannot hand on a double quote, a control character or a backslash at the end");
    }
    None
}

/// A start's options as the text that follows the title's executable in the
/// line the F1 menu starts the game again with (`VICTORY_MENU_ARGS`, read by
/// Windows PowerShell): the picture, DLSS, Ray Reconstruction, frame
/// generation, frame rate and HDR options and each `--set` entry that can be
/// handed on ([`left_behind`]), after `--restarted`.
///
/// `--res`, `--dlss` and `--fg-type` are words of the fixed lists above and
/// `--fps`, `--framegen` and `--hdr-white` numbers, so only the `--set`
/// entries are quoted.
/// `--preload` is not carried: the menu asks for a preload by itself
/// (`VICTORY_PRELOAD=1`), for that one start.
///
/// `res`: the picture the start has (`settings`' `VICTORY_MENU_RES`, the menu's
/// file over `--res`), not the option: the restart tells a picture chosen in F1
/// from it, and with `--res` handed on, a picture line the file already held at
/// the first start read as one chosen since.
///
/// `had`: the menu's lines `--set` goes over at this start ([`lost_to_set`]),
/// handed on as `--menu-had` by the same rules as the `--set` entries.
fn carried(o: &Play, res: &str, had: &[String]) -> String {
    let mut line = format!(" --restarted --res {res} --dlss {} --fg-type {} --fps {}", o.dlss, o.fg_type, o.fps);
    if o.series_s {
        line.push_str(" --series-s");
    }
    if let Some(times) = o.framegen {
        line.push_str(&format!(" --framegen {times}"));
    }
    if o.no_framegen_ready {
        line.push_str(" --no-framegen-ready");
    }
    // Ray Reconstruction and HDR as options, under the menu's file as at the first start:
    // their F1 rows saved since (off saved empty) still take them back.
    if o.ray_reconstruction {
        line.push_str(" --ray-reconstruction");
    }
    if o.hdr {
        line.push_str(" --hdr");
    }
    if let Some(white) = o.hdr_white {
        line.push_str(&format!(" --hdr-white {white}"));
    }
    for entry in o.more.iter().filter(|entry| left_behind(entry).is_none()) {
        line.push_str(" --set ");
        line.push_str(&quoted(entry));
    }
    // A line left behind here only means the file's line wins at the restart, as it did
    // before lines were handed on at all: nothing to say for it.
    for entry in had.iter().filter(|entry| left_behind(entry).is_none()) {
        line.push_str(" --menu-had ");
        line.push_str(&quoted(entry));
    }
    line
}

/// The menu's lines that `--set` goes over at this start, as `NAME=value`
/// (the file's last line for each name): handed on to a restart from the menu
/// (`--menu-had`, [`carried`]), where a line still as it was loses to `--set`
/// again instead of going over it ([`settings`]).
///
/// At a first start, the file's line of each `--set` name. At a restart, the
/// lines handed on that are still in the file as they were, of a name `--set`
/// still gives: one the player changed in F1 went over `--set` here and is not
/// handed on, so a restart after that one keeps the player's choice too.
///
/// The file holds values, not when they were written: a row put back in F1 to
/// the very value the file had at the first start reads as unchanged, and
/// `--set` wins it.
fn lost_to_set(o: &Play, menu: &[(String, String)]) -> Vec<String> {
    let saved = |k: &str| menu.iter().rev().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    // The names `--set` gives, trimmed as `settings` applies them.
    let by_hand: Vec<&str> = o.more.iter().filter_map(|m| m.split_once('=')).map(|(k, _)| k.trim()).collect();
    let mut lost: Vec<String> = Vec::new();
    let mut add = |k: &str, v: &str| {
        // Once a name; the menu's own choices are not read as switches (`settings`).
        if !k.starts_with("VICTORY_MENU_") && !lost.iter().any(|l| l.split_once('=').is_some_and(|(n, _)| n == k)) {
            lost.push(format!("{k}={v}"));
        }
    };
    if o.restarted {
        for (k, v) in o.menu_had.iter().filter_map(|h| h.split_once('=')) {
            let (k, v) = (k.trim(), v.trim());
            if by_hand.contains(&k) && saved(k) == Some(v) {
                add(k, v);
            }
        }
    } else {
        for k in &by_hand {
            if let Some(v) = saved(k) {
                add(k, v);
            }
        }
    }
    lost
}

/// The settings of a start and whether it is the Series S profile: the
/// options, what the menu saved over them (`menu`), `--set` over both.
///
/// A restart from the menu (`o.restarted`) has the last two the other way
/// round: its `--set` entries are the first start's, handed on, and what the
/// menu saved since goes over them. A line the file held at the first start,
/// which `--set` went over there, is handed on as well (`--menu-had`,
/// [`lost_to_set`]): still as it was, it is no change made in F1 and `--set`
/// keeps going over it.
///
/// `streamline`: the folder with NVIDIA's files, if there is one.
fn settings(o: &Play, menu: &[(String, String)], streamline: Option<&Path>) -> (BTreeMap<String, String>, bool) {
    let saved = |k: &str| menu.iter().rev().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    let series_s = saved("VICTORY_MENU_CONSOLE").map_or(o.series_s, |c| c == "series-s");
    let res = saved("VICTORY_MENU_RES").filter(|r| RESOLUTIONS.contains(r)).unwrap_or(&o.res);
    let dlss = saved("VICTORY_MENU_DLSS").filter(|d| DLSS_MODES.contains(d)).unwrap_or(&o.dlss);
    // 0: off; 2 to 6: that many frames shown for each one rendered (1, from an older file: 2).
    let (mut framegen, mut times) = (o.framegen.is_some(), o.framegen.unwrap_or(2));
    if let Some(saved) = saved("VICTORY_MENU_FRAMEGEN") {
        let n = saved.parse::<u32>().ok().filter(|n| (1..=6).contains(n));
        framegen = n.is_some();
        if let Some(n) = n.filter(|n| *n >= 2) {
            times = n;
        }
    }
    let fg_type = saved("VICTORY_MENU_FG_TYPE").filter(|t| FG_TYPES.contains(t)).unwrap_or(&o.fg_type);
    let fps = saved("VICTORY_MENU_FPS")
        .and_then(|f| f.parse::<u32>().ok())
        .filter(|f| (1..=1000).contains(f))
        .unwrap_or(o.fps);

    let mut s: BTreeMap<String, String> = SETTINGS.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    let mut set = |k: &str, v: &str| drop(s.insert(k.to_owned(), v.to_owned()));
    if !series_s {
        match res {
            "1440" => set("VICTORY_NATIVE_1440P", "1"),
            "1080to1440" => set("VICTORY_RENDER_1080P", "1"),
            "wide" => {
                set("VICTORY_NATIVE_1440P", "1");
                set("VICTORY_DISPLAY_WIDE", "5120x1440");
            }
            // 21:9, made the same way as 32:9
            "ultrawide" => {
                set("VICTORY_NATIVE_1440P", "1");
                set("VICTORY_DISPLAY_WIDE", "3440x1440");
            }
            _ => {}
        }
    }
    let (mut dlss_on, mut framegen_x) = (false, None);
    if dlss != "off"
        && let Some(dir) = streamline
    {
        dlss_on = true;
        set("VICTORY_DLSS", "1");
        set("VICTORY_DLSS_MODE", dlss);
        set("VICTORY_STREAMLINE_DIR", &dir.to_string_lossy());
        // Ray Reconstruction takes Super Resolution's place at the upscale, so it is
        // asked for only with DLSS on. Set here, before the menu's lines are laid over:
        // F1's row saved off (an empty value) takes the option back, and `--set` wins.
        if o.ray_reconstruction {
            set("VICTORY_DLSS_RR", "1");
        }
        if framegen {
            framegen_x = Some(times);
        } else if !o.no_framegen_ready {
            framegen_x = Some(0); // ready, off
        }
        if let Some(x) = framegen_x {
            set("VICTORY_FRAMEGEN", "1");
            set("VICTORY_FRAMEGEN_X", &x.to_string());
            // Frame generation takes 1.5 to 2 GB of the card's memory, which the layer
            // otherwise fills with textures: on from the start it is left a fifth of the
            // budget; ready but off, a little less is held back.
            set("VICTORY_TEXTURE_ROOM_PERCENT", if framegen { "80" } else { "86" });
        }
    }
    // AMD FSR 3 frame generation, made ready as DLSS frame generation is: auto, the layer uses
    // it only where DLSS frame generation does not run; fsr, DLSS frame generation is not asked.
    // The layer checks the files and the card and says at the start what runs and why not.
    if fg_type != "dlss" && (framegen || !o.no_framegen_ready) {
        set("VICTORY_FSR_FRAMEGEN", "1");
        if fg_type == "fsr" {
            s.remove("VICTORY_FRAMEGEN");
        }
        let mut set = |k: &str, v: &str| drop(s.insert(k.to_owned(), v.to_owned()));
        let x = *framegen_x.get_or_insert(if framegen { times } else { 0 });
        set("VICTORY_FRAMEGEN_X", &x.to_string());
        if !s.contains_key("VICTORY_TEXTURE_ROOM_PERCENT") {
            s.insert("VICTORY_TEXTURE_ROOM_PERCENT".to_owned(), if framegen { "80" } else { "86" }.to_owned());
        }
    }
    let mut set = |k: &str, v: &str| drop(s.insert(k.to_owned(), v.to_owned()));
    set("VICTORY_FRAME_INTERVAL_US", &(1_000_000.0 / f64::from(fps)).round().to_string());
    // HDR10 output and its paper white: before `--set` and the menu's file, so both go over
    // them (an F1 choice saved empty turns VICTORY_HDR off).
    if o.hdr {
        set("VICTORY_HDR", "1");
    }
    if let Some(white) = o.hdr_white {
        set("VICTORY_HDR_WHITE", &white.to_string());
    }
    // `--set`: over the menu's file at a start, under it at a restart from the menu.
    // A picture chosen in F1 also takes the place of a wide size handed on from the first
    // start: left in, the title would be patched to that size whatever was chosen (run.rs
    // takes the wide path whenever VICTORY_DISPLAY_WIDE is set). Chosen means other than the
    // picture handed on (`--res` at a restart is the first start's, `carried`): the same
    // line in the file since the first start keeps the size it had there.
    let picture_changed = saved("VICTORY_MENU_RES").is_some_and(|r| RESOLUTIONS.contains(&r) && r != o.res);
    let by_hand = |s: &mut BTreeMap<String, String>| {
        for (k, v) in o.more.iter().filter_map(|m| m.split_once('=')) {
            let k = k.trim();
            if o.restarted && picture_changed && k == "VICTORY_DISPLAY_WIDE" {
                continue;
            }
            s.insert(k.to_owned(), v.trim().to_owned());
        }
    };
    // At a restart: the lines `--set` went over at the first start and that are still as
    // they were, which go under `--set` again.
    let lost = if o.restarted { lost_to_set(o, menu) } else { Vec::new() };
    if o.restarted {
        by_hand(&mut s);
    }
    for (k, v) in menu.iter().filter(|(k, _)| !k.starts_with("VICTORY_MENU_")) {
        if lost.iter().any(|l| l.split_once('=').is_some_and(|(n, _)| n == k)) {
            continue;
        }
        if v.is_empty() {
            s.remove(k);
        } else {
            s.insert(k.clone(), v.clone());
        }
    }
    if !o.restarted {
        by_hand(&mut s);
    }
    // The Series S profile has no 1440p-class output: a wide size given by `--set` or the
    // menu's file is left out, as `--res wide` is above (run.rs otherwise ends the start with
    // "1440p output needs the Series X profile"; a restart after CONSOLE was changed to
    // Series S in F1 hands on the first start's wide size). Said here, where it is known:
    // only `prepare` and a precompile's `settle` ask for these settings outside the tests,
    // each in a process of its own.
    if series_s && let Some(size) = s.remove("VICTORY_DISPLAY_WIDE") {
        println!("VICTORY_DISPLAY_WIDE={size} is left out: the Series S profile has no wide picture (it needs Series X).");
    }
    // For the menu: what it shows as the current choices.
    let mut set = |k: &str, v: &str| drop(s.insert(k.to_owned(), v.to_owned()));
    set("VICTORY_MENU_CONSOLE", if series_s { "series-s" } else { "series-x" });
    set("VICTORY_MENU_RES", res);
    set("VICTORY_MENU_DLSS", if dlss_on { dlss } else { "off" });
    set("VICTORY_MENU_FRAMEGEN", &framegen_x.unwrap_or(0).to_string());
    set("VICTORY_MENU_FG_TYPE", fg_type);
    set("VICTORY_MENU_FPS", &fps.to_string());
    (s, series_s)
}

/// `year-month-day-hour-minute-second` (UTC) of `seconds` since 1970.
fn stamp(seconds: u64) -> String {
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    // (Howard Hinnant's civil-from-days.)
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (day, month) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}{month:02}{day:02}-{:02}{:02}{:02}", rest / 3600, rest % 3600 / 60, rest % 60)
}

/// A new log file's name under `logs`, the thirty newest of ours kept. The
/// process id is part of it: two starts in one second (a test beside a
/// player's own start, 2026-11-26) had the same name, and one of them was
/// left without a log. Ten were kept before: one evening's short test
/// starts (2026-11-27) pushed out every real session of the day, the
/// device removals among them.
fn log_file(logs: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(logs).with_context(|| format!("creating {}", logs.display()))?;
    let mut old: Vec<PathBuf> = std::fs::read_dir(logs)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        // ("play-": the name before 2026-11-27; it sorts first, so goes first.)
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(LOG_PREFIX) || n.to_string_lossy().starts_with("play-")))
        .collect();
    old.sort();
    // 29 old ones and the new one: the thirty newest.
    for gone in old.iter().rev().skip(29) {
        let _ = std::fs::remove_file(gone);
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    Ok(logs.join(format!("{LOG_PREFIX}{}-{}.log", stamp(now), std::process::id())))
}

/// The start of the built-in launcher's log names (scripts\play-foxhound.ps1's
/// are `victory-nvidia-<date>-<time>.log`, kept apart from these).
const LOG_PREFIX: &str = "victory-nvidia-play-";

/// Runs the fetcher: NVIDIA's files from NVIDIA's GitHub into `to`. `rr`:
/// Ray Reconstruction's two as well. The script gets only what is not there
/// yet, so a second run for those two downloads nothing else.
fn fetch(to: &Path, rr: bool) -> Result<()> {
    std::fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
    let script = to.join("get-nvidia-sdks.ps1");
    std::fs::write(&script, FETCH).with_context(|| format!("writing {}", script.display()))?;
    let mut fetcher = std::process::Command::new("powershell.exe");
    fetcher.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]).arg(&script).arg("-To").arg(to);
    if rr {
        fetcher.arg("-RayReconstruction");
    }
    let status = fetcher.status().context("starting Windows PowerShell")?;
    let _ = std::fs::remove_file(&script);
    let bin = to.join("Streamline").join("bin").join("x64");
    // The script fails as a whole when any file it was asked for is missing. Where DLSS's
    // own are there and only Ray Reconstruction's two are not, that is what is said: the
    // title still runs with DLSS, and Super Resolution takes the upscaling.
    anyhow::ensure!(
        !(rr && has_streamline(&bin) && !has_rr(&bin)),
        "Ray Reconstruction's two files ({}) did not arrive (see above); Super Resolution runs",
        RR_FILES.join(", ")
    );
    anyhow::ensure!(
        status.success() && has_streamline(&bin),
        "NVIDIA's files did not arrive (see above); the title runs without DLSS and frame generation"
    );
    Ok(())
}

/// `victory get-dlss`; `rr` (`--ray-reconstruction`): Ray Reconstruction's
/// two files as well.
pub(crate) fn get_dlss(rr: bool) -> Result<()> {
    let to = nvidia_home()?;
    let _ = std::fs::remove_file(to.join("declined"));
    fetch(&to, rr)
}

/// The folder Ray Reconstruction's two files are missing from, at a start
/// whose settings `s` ask for it with DLSS on: the one the layer will load
/// NVIDIA's files from (`VICTORY_STREAMLINE_DIR`). `None`: not asked for, or
/// both are there.
fn rr_missing_from(s: &BTreeMap<String, String>) -> Option<PathBuf> {
    let on = |k: &str| s.get(k).is_some_and(|v| v.trim() == "1");
    if !on("VICTORY_DLSS") || !on("VICTORY_DLSS_RR") {
        return None;
    }
    let folder = PathBuf::from(s.get("VICTORY_STREAMLINE_DIR").filter(|d| !d.trim().is_empty())?);
    (!has_rr(&folder)).then_some(folder)
}

/// With Ray Reconstruction on and its two files missing from `folder` (the
/// start's NVIDIA folder): fetched first, with no question (turning it on
/// was the choice, as with MFG Unlocker), but only into the folder `get-dlss`
/// fills. A folder `VICTORY_STREAMLINE_DIR` names, or one beside the program,
/// is someone's own: nothing is put there, and the reason is said.
fn bring_rr(folder: &Path) {
    let ours = nvidia_home().ok().filter(|to| same_folder(folder, &to.join("Streamline").join("bin").join("x64")));
    let Some(to) = ours else {
        println!(
            "RAY RECONSTRUCTION is on, but the NVIDIA folder in use ({}) has no {}, and it is not",
            folder.display(),
            RR_FILES.join(" / ")
        );
        println!("the one this program fills: DLSS Super Resolution runs in its place.");
        return;
    };
    println!("RAY RECONSTRUCTION is on and its two NVIDIA files are not on this PC yet: downloading them (46 MB, once).");
    if let Err(e) = fetch(&to, true) {
        println!("{e:#}");
    }
}

/// Asks once, at a start without NVIDIA's files, whether to fetch them.
fn offer_dlss() {
    let Ok(to) = nvidia_home() else { return };
    let declined = to.join("declined");
    if declined.exists() || !std::io::stdin().is_terminal() {
        println!("No NVIDIA files: running without DLSS and frame generation (`victory get-dlss` fetches them).");
        return;
    }
    println!("NVIDIA's DLSS and frame generation files are not on this PC yet. They are NVIDIA's own,");
    println!("under NVIDIA's licences, and come from github.com/NVIDIA-RTX/Streamline (about 70 MB, once).");
    print!("Download them now? [Y/n] ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    let _ = std::io::stdin().read_line(&mut answer);
    if answer.trim().to_ascii_lowercase().starts_with('n') {
        let _ = std::fs::create_dir_all(&to);
        let _ = std::fs::write(&declined, "asked once; `victory get-dlss` fetches them\r\n");
        println!("Not downloaded. `victory get-dlss` does it later; the title runs with its own upscaling.");
    } else if let Err(e) = fetch(&to, false) {
        // (Ray Reconstruction's two are fetched by `prepare`, once the settings say it is on.)
        println!("{e:#}");
    }
}

/// Runs the AMD fetcher: AMD's FSR 3 files from AMD's GitHub into `to`.
fn fetch_fsr(to: &Path) -> Result<()> {
    std::fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
    let script = to.join("get-amd-fsr.ps1");
    std::fs::write(&script, FETCH_FSR).with_context(|| format!("writing {}", script.display()))?;
    let status = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&script)
        .arg("-To")
        .arg(to)
        .status()
        .context("starting Windows PowerShell")?;
    let _ = std::fs::remove_file(&script);
    anyhow::ensure!(
        status.success() && has_fsr(to),
        "AMD's files did not arrive (see above); the title runs without FSR 3 frame generation"
    );
    Ok(())
}

/// `victory get-fsr`.
pub(crate) fn get_fsr() -> Result<()> {
    let to = amd_home()?;
    let _ = std::fs::remove_file(to.join("declined"));
    fetch_fsr(&to)
}

/// Asks once, at a start that would use FSR 3 without AMD's files, whether to fetch them.
fn offer_fsr(card: &str) {
    let Ok(to) = amd_home() else { return };
    let declined = to.join("declined");
    if declined.exists() || !std::io::stdin().is_terminal() {
        println!("No AMD FSR 3 files: frame generation stays off on this card (`victory get-fsr` fetches them).");
        return;
    }
    if card.is_empty() {
        println!("FSR 3 frame generation is chosen, and AMD's files for it are not on this PC yet.");
    } else {
        println!("This card ({card}) has no DLSS frame generation (it needs an RTX 40 or later), but AMD's");
        println!("FSR 3 frame generation runs on it (2x). AMD's files for it are not on this PC yet.");
    }
    println!("They are AMD's own, under AMD's licence, and come from github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK");
    println!("(about 30 MB, once).");
    print!("Download them now? [Y/n] ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    let _ = std::io::stdin().read_line(&mut answer);
    if answer.trim().to_ascii_lowercase().starts_with('n') {
        let _ = std::fs::create_dir_all(&to);
        let _ = std::fs::write(&declined, "asked once; `victory get-fsr` fetches them\r\n");
        println!("Not downloaded. `victory get-fsr` does it later; the title runs without frame generation.");
    } else if let Err(e) = fetch_fsr(&to) {
        println!("{e:#}");
    }
}

/// `scripts\get-mfg-unlocker.ps1`, run by Windows PowerShell.
const FETCH_MFG: &str = include_str!("../../../scripts/get-mfg-unlocker.ps1");

/// The mod's DLL, under its own name: loaded by this program (main.rs, [`load_mfg`]), not by
/// Windows in place of one of its own, so nothing is renamed or put beside the game.
const MFG_DLL: &str = "MFGUnlocker.dll";

/// Where `victory get-mfg` puts MFG Unlocker.
fn mfg_home() -> Result<PathBuf> {
    Ok(home()?.join("mfg-unlocker"))
}

/// A GeForce RTX of the 20 or 30 series ("NVIDIA GeForce RTX 3080", "... RTX 2060 SUPER"): DLSS
/// runs, DLSS Frame Generation only with MFG Unlocker. Not the workstation cards: an "RTX 2000
/// Ada Generation" runs DLSS Frame Generation itself (upstream issue 312).
fn older_rtx(name: &str) -> bool {
    victory_hle::streamline::rtx_generation(name).is_some_and(|(series, workstation)| !workstation && matches!(series, 20 | 30))
}

/// Runs the fetcher: MFG Unlocker from its author's GitHub release into `to`.
fn fetch_mfg(to: &Path) -> Result<()> {
    std::fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
    let script = to.join("get-mfg-unlocker.ps1");
    std::fs::write(&script, FETCH_MFG).with_context(|| format!("writing {}", script.display()))?;
    let status = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&script)
        .arg("-To")
        .arg(to)
        .status()
        .context("starting Windows PowerShell")?;
    let _ = std::fs::remove_file(&script);
    anyhow::ensure!(
        status.success() && to.join(MFG_DLL).is_file(),
        "MFG Unlocker did not arrive (see above); the game runs without it"
    );
    Ok(())
}

/// `victory get-mfg`: fetches it (F1's MFG UNLOCKER turns it on).
pub(crate) fn get_mfg() -> Result<()> {
    let to = mfg_home()?;
    let _ = std::fs::remove_file(to.join("declined"));
    fetch_mfg(&to)?;
    println!("Turn it on in the game: F1, MFG UNLOCKER, ON (or `victory play --set VICTORY_MFG_UNLOCKER=1`).");
    Ok(())
}

/// Asks once, on an RTX 20 or 30 card, whether to turn MFG Unlocker on. No is the default: it is
/// someone else's mod, NVIDIA does not support what it does, and it was not tested here.
/// `true`: turned on (saved in `menu_file`, as the F1 menu would).
fn offer_mfg(card: &str, menu_file: &Path) -> bool {
    let Ok(to) = mfg_home() else { return false };
    let declined = to.join("declined");
    if declined.exists() || !std::io::stdin().is_terminal() {
        return false;
    }
    println!("This card ({card}) runs DLSS, but NVIDIA's DLSS frame generation only on RTX 40 and later.");
    println!("MFG Unlocker, someone else's mod (github.com/dashdogy/MFG-Unlocker, MIT licence, about 5 MB),");
    println!("unlocks it on RTX 20 and 30 cards. NVIDIA does not support that, and it was not tested with");
    println!("this game. On, it is downloaded now and at every start loaded by victory.exe; F1, MFG UNLOCKER");
    println!("turns it off again. Off, the game uses AMD's FSR 3 frame generation (2x) on this card.");
    print!("Turn MFG Unlocker on? [y/N] ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    let _ = std::io::stdin().read_line(&mut answer);
    let _ = std::fs::create_dir_all(&to);
    if !answer.trim().to_ascii_lowercase().starts_with('y') {
        let _ = std::fs::write(&declined, "asked once; F1, MFG UNLOCKER turns it on\r\n");
        println!("Left off. F1, MFG UNLOCKER turns it on later.");
        return false;
    }
    let mut text = std::fs::read_to_string(menu_file).unwrap_or_default();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push_str("\r\n");
    }
    text.push_str("VICTORY_MFG_UNLOCKER=1\r\n");
    if let Err(e) = std::fs::write(menu_file, text) {
        println!("Could not save the choice ({e}); on for this start only.");
    }
    true
}

/// With MFG Unlocker on: the DLL, fetched first where it is missing (no question: turning it on
/// was the choice). `None`: not there (the reason said).
fn mfg_dll() -> Option<PathBuf> {
    let to = mfg_home().ok()?;
    let dll = to.join(MFG_DLL);
    if !dll.is_file() {
        println!("MFG UNLOCKER is on and not on this PC yet: downloading it.");
        if let Err(e) = fetch_mfg(&to) {
            println!("{e:#}");
            return None;
        }
    }
    Some(dll)
}

/// Loads MFG Unlocker (`VICTORY_MFG_UNLOCKER_DLL`, set by [`prepare`] with the option on) into
/// this process, before the layer makes its device or loads Streamline: it wraps NVIDIA's frame
/// generation from there, as it would loaded by Windows in place of `winmm.dll`. It writes its
/// own logs and settings (`RTXMFG-...`) beside the program; Backspace opens its menu.
pub(crate) fn load_mfg() {
    let Some(dll) = std::env::var_os("VICTORY_MFG_UNLOCKER_DLL").filter(|v| !v.is_empty()).map(PathBuf::from) else {
        return;
    };
    match victory_hle::streamline::load_mod("MFG Unlocker (F1, MFG UNLOCKER)", &dll) {
        Ok(()) => println!("MFG Unlocker loaded ({}). Backspace opens its menu.", dll.display()),
        Err(code) => println!("MFG Unlocker did not load (Windows error {code}): running without it."),
    }
}

/// `D3D12` beside this program: where Windows looks for Microsoft's newer
/// Direct3D 12 runtime (main.rs's `D3D12SDKPath`).
fn d3d12_dir() -> Result<PathBuf> {
    let program = std::env::current_exe().context("this program's own path")?;
    Ok(program.parent().map(Path::to_path_buf).unwrap_or_default().join("D3D12"))
}

/// The highest shader model the card the game runs on has (the one with the
/// most memory of its own, not Windows' first adapter), asked by a process of
/// our own (`victory shader-model`: a process keeps the first Direct3D 12
/// runtime it loads, and this one is yet to choose). `None`: no answer.
///
/// `adapter`: the `VICTORY_ADAPTER` the game is given (the start's settings,
/// else the launcher's, which is kept), handed to the probe in place of this
/// process's own: a `--set` or menu one is put in only before the game
/// starts, so the probe judged a card the game did not run on.
fn shader_model(adapter: Option<&str>) -> Option<(u32, u32)> {
    let program = std::env::current_exe().ok()?;
    let mut probe = std::process::Command::new(program);
    probe.arg("shader-model").env_remove("VICTORY_LOG_FILE").env_remove("VICTORY_ADAPTER");
    // The card the game's settings name, if they name one.
    if let Some(adapter) = adapter {
        probe.env("VICTORY_ADAPTER", adapter);
    }
    let out = probe
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let (major, minor) = text.lines().rev().find_map(|l| l.trim().split_once('.'))?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}

/// Runs the fetcher: Microsoft's D3D12Core.dll from nuget.org into `to`.
fn fetch_d3d12(to: &Path) -> Result<()> {
    std::fs::create_dir_all(to).with_context(|| format!("creating {} (beside victory.exe)", to.display()))?;
    let script = std::env::temp_dir().join(format!("victory-get-d3d12-{}.ps1", std::process::id()));
    std::fs::write(&script, FETCH_D3D12).with_context(|| format!("writing {}", script.display()))?;
    let status = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&script)
        .arg("-To")
        .arg(to)
        .status()
        .context("starting Windows PowerShell")?;
    let _ = std::fs::remove_file(&script);
    anyhow::ensure!(
        status.success() && to.join("D3D12Core.dll").is_file(),
        "Microsoft's Direct3D 12 runtime did not arrive (see above)"
    );
    Ok(())
}

/// `victory get-d3d12`.
pub(crate) fn get_d3d12() -> Result<()> {
    fetch_d3d12(&d3d12_dir()?)
}

/// Makes sure the GPU runs the translated shaders' model (6.6) before the
/// title starts: where Windows' own Direct3D 12 does not (Windows 10),
/// Microsoft's newer runtime is fetched beside this program, after asking.
/// Below 6.6 every pipeline is refused and the title closes within seconds,
/// so a start that still cannot run it stops here, saying why.
///
/// On Windows 10 the runtime is fetched even where its own reports 6.6 or
/// more (an up-to-date driver says 6.8): Windows 10's own Direct3D 12
/// refuses the root signatures the translated shaders need (descriptor
/// heaps indexed directly), and the title closed a second after its first
/// frame (2026-11-27, Windows 10 21H2 LTSC with an RTX 4060, issue #290;
/// #123 and discussion #186 found the same refusal).
fn check_shader_model(adapter: Option<&str>) -> Result<()> {
    let needed = victory_hle::streamline::SHADER_MODEL_NEEDED;
    let Some(found) = shader_model(adapter) else { return Ok(()) };
    let to = d3d12_dir()?;
    let had = to.join("D3D12Core.dll").is_file();
    let windows_10 = !had && crate::windows_build().is_some_and(|build| build < 22000);
    if found >= needed && !windows_10 {
        return Ok(());
    }
    if !had {
        if found < needed {
            println!("This PC's Direct3D 12 runs shader model {}.{}, and the game's translated shaders need 6.6.", found.0, found.1);
            println!("Windows 10's own Direct3D 12 stops at 6.5; Microsoft's newer runtime (the D3D12 Agility SDK)");
            println!("runs 6.6.");
        } else {
            println!("This is Windows 10: its own Direct3D 12 refuses root signatures the game's translated shaders");
            println!("need, and the game would close at the start. Microsoft's newer runtime (the D3D12 Agility SDK)");
            println!("takes them.");
        }
        println!("It is Microsoft's own, under Microsoft's licence, from nuget.org (about 22 MB, once),");
        println!("and goes into {}.", to.display());
        let yes = if std::io::stdin().is_terminal() {
            print!("Download it now? [Y/n] ");
            let _ = std::io::stdout().flush();
            let mut answer = String::new();
            let _ = std::io::stdin().read_line(&mut answer);
            !answer.trim().to_ascii_lowercase().starts_with('n')
        } else {
            true
        };
        if yes {
            match fetch_d3d12(&to) {
                Ok(()) => match {
                    // This process is yet to load Direct3D 12: it asks for the file now there.
                    crate::match_d3d12_core();
                    shader_model(adapter)
                } {
                    Some(now) if now >= needed => {
                        println!("Shader model {}.{} with Microsoft's runtime. Starting the game.", now.0, now.1);
                        return Ok(());
                    }
                    now => {
                        let now = now.unwrap_or(found);
                        println!("With Microsoft's runtime the GPU still runs shader model {}.{}.", now.0, now.1);
                    }
                },
                Err(e) => println!("{e:#}"),
            }
        }
    }
    if found >= needed {
        println!("Starting with Windows 10's own Direct3D 12: the game may close at the start.");
        println!("`victory get-d3d12` fetches Microsoft's newer runtime later.");
        return Ok(());
    }
    let now = shader_model(adapter).unwrap_or(found);
    anyhow::bail!(
        "this PC's Direct3D 12 runs shader model {}.{}, and the game needs 6.6: every shader would be \
         refused and the game would close at once. {}",
        now.0,
        now.1,
        if to.join("D3D12Core.dll").is_file() {
            "Microsoft's newer runtime is in place (D3D12 beside victory.exe), so it is the graphics \
             driver: update it, or use Windows 11"
        } else {
            "`victory get-d3d12` fetches Microsoft's newer runtime into D3D12 beside victory.exe; \
             or use Windows 11"
        }
    )
}

/// DLLs beside this program under the names of Windows' own that it loads (a
/// mod's proxy: MFG Unlocker as `winmm.dll` unlocks DLSS Frame Generation on
/// RTX 20 and 30 cards), for the log: a report then says what else ran.
fn mod_dlls(here: &Path) -> Vec<String> {
    const NAMES: [&str; 7] = ["winmm.dll", "version.dll", "dxgi.dll", "d3d12.dll", "xinput1_4.dll", "dinput8.dll", "winhttp.dll"];
    NAMES.iter().filter(|n| here.join(n).is_file()).map(|n| (*n).to_owned()).collect()
}

/// How long the first start of a new victory.exe plays before it restarts.
const WARMUP_SECONDS: u32 = 30;

/// The file that says this victory.exe (its bytes) had its warm-up start:
/// `%LOCALAPPDATA%\victory\warmed\<hash>`. `None`: the exe could not be read.
fn warmup_mark(home: &Path, program: &Path) -> Option<PathBuf> {
    let bytes = std::fs::read(program).ok()?;
    let hash = blake3::hash(&bytes).to_hex();
    Some(home.join("warmed").join(&hash.as_str()[..16]))
}

/// The `VICTORY_ADAPTER` a start's settings will give the game, worked out
/// from `--set` and the menu's file by the order [`settings`] lays them in (a
/// start: `--set` over the file; a restart from the menu: the file over
/// `--set`, but for a line `--set` went over at the first start that is still
/// as it was). An empty value in the file unsets it, as there.
///
/// Known before the settings are: the shader model probe needs it before the
/// DLSS download is offered, so a PC that cannot run the game is told so first
/// (and `settings` says what it leaves out, which said twice would read as two
/// starts).
fn adapter_asked(o: &Play, menu: &[(String, String)]) -> Option<String> {
    const NAME: &str = "VICTORY_ADAPTER";
    // The last `--set` for it, trimmed as `settings` applies it.
    let by_hand = o
        .more
        .iter()
        .filter_map(|m| m.split_once('='))
        .filter(|(k, _)| k.trim() == NAME)
        .last()
        .map(|(_, v)| v.trim().to_owned());
    // The file's last line for it, unless it goes under `--set` at this restart.
    let under_set = o.restarted && lost_to_set(o, menu).iter().any(|l| l.split_once('=').is_some_and(|(n, _)| n == NAME));
    let saved = menu.iter().rev().find(|(k, _)| k == NAME).filter(|_| !under_set).map(|(_, v)| v.clone());
    if (o.restarted && saved.is_some()) || by_hand.is_none() {
        saved.filter(|v| !v.is_empty())
    } else {
        by_hand
    }
}

/// What a start needs once its settings are in the environment.
pub(crate) struct Ready {
    pub(crate) exe: PathBuf,
    pub(crate) series_s: bool,
}

/// The title's executable: the one `named`, else `GAME` beside this
/// program (`here`), else in the current folder; in its plain form.
fn title(named: Option<&Path>, here: &Path) -> Result<PathBuf> {
    let exe = match named {
        Some(exe) => exe.to_path_buf(),
        None => [here.join(GAME), PathBuf::from(GAME)].into_iter().find(|p| p.is_file()).with_context(|| {
            format!(
                "no {GAME} beside this program ({}): put the program into your own dump's folder, \
                 or name the title's executable (`victory play <path to {GAME}>`)",
                here.display()
            )
        })?,
    };
    anyhow::ensure!(exe.is_file(), "no {}", exe.display());
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    // (Windows' own long form `\\?\C:\...` back to the plain one.)
    Ok(PathBuf::from(exe.to_string_lossy().trim_start_matches(r"\\?\").to_owned()))
}

/// Puts a start's settings into the environment: every `VICTORY_...`
/// variable but those in `KEPT` (compared without case, [`stale_switch`]) is
/// cleared first, then `s` is set. Called first thing, before any thread of
/// ours is started.
fn put(s: &BTreeMap<String, String>) {
    let leftover: Vec<String> = std::env::vars_os()
        .filter_map(|(k, _)| k.into_string().ok())
        .filter(|k| stale_switch(k))
        .collect();
    // SAFETY: the first thing this process does: no other thread of ours runs yet.
    unsafe {
        for k in leftover {
            std::env::remove_var(k);
        }
        for (k, v) in s {
            std::env::set_var(k, v);
        }
    }
}

/// `victory precompile`: what a start with the same options translates and
/// builds, made before the title is started.
#[derive(clap::Args, Clone, Debug)]
pub(crate) struct Precompile {
    /// Every option of `play`, so that the settings (some are in the shader
    /// cache's key) are the ones the game then starts with. The title's
    /// executable may be named by its folder here too.
    #[command(flatten)]
    pub(crate) play: Play,
    /// Translation threads (default: every logical core).
    #[arg(long)]
    pub(crate) jobs: Option<usize>,
    /// Every file of the title's folder read for shaders, as `victory
    /// shaders` does, not only its programs and its shader files.
    #[arg(long)]
    pub(crate) deep: bool,
    /// Only the shaders: no host pipelines.
    #[arg(long)]
    pub(crate) shaders_only: bool,
    /// Every pipeline the title ever created on this PC, not only those
    /// earlier runs drew with.
    #[arg(long)]
    pub(crate) every_pipeline: bool,
    /// Says whether a precompile is worth offering, once per build and
    /// translator settings: exit status 10 when it is, 0 when not. Does
    /// nothing else (no device is opened): PLAY.cmd asks with it at a start.
    #[arg(long)]
    pub(crate) offer: bool,
}

/// The settings a start with these options would run with, put into the
/// environment, and the title's executable: nothing else a start does.
/// Called first thing, as `prepare` is. What `prepare` adds after
/// `settings` (AMD's folder, MFG Unlocker, the warm-up restart, the menu's
/// and the log's names) changes neither a translation nor a pipeline, and
/// nothing is asked or fetched here.
pub(crate) fn settle(o: &Play) -> Result<PathBuf> {
    let program = std::env::current_exe().context("this program's own path")?;
    let here = program.parent().map(Path::to_path_buf).unwrap_or_default();
    // A folder stands for the title's executable in it (`play` itself takes
    // only the executable, and goes on doing so).
    let named = o.exe.as_ref().map(|p| if p.is_dir() { p.join(GAME) } else { p.clone() });
    let exe = title(named.as_deref(), &here)?;
    // What the F1 menu saved goes over the options, as at a start.
    let home = home()?;
    let menu = parse_menu(&std::fs::read_to_string(home.join("victory-settings.txt")).unwrap_or_default());
    // NVIDIA's files where they already are; nothing is offered here.
    let streamline = streamline_dir(&here);
    let (s, _) = settings(o, &menu, streamline.as_deref());
    put(&s);
    Ok(exe)
}

/// Finds the title, puts the settings into the environment and names the
/// log file (`VICTORY_LOG_FILE`). Called first thing, before any thread of
/// ours is started and before logging is set up.
pub(crate) fn prepare(o: &Play) -> Result<Ready> {
    let program = std::env::current_exe().context("this program's own path")?;
    let here = program.parent().map(Path::to_path_buf).unwrap_or_default();
    let exe = title(o.exe.as_deref(), &here)?;

    let home = home()?;
    std::fs::create_dir_all(&home).with_context(|| format!("creating {}", home.display()))?;
    let menu_file = home.join("victory-settings.txt");
    let menu = parse_menu(&std::fs::read_to_string(&menu_file).unwrap_or_default());
    // The shader model of the card the game will run on, before anything is offered for
    // download: a PC that cannot run the game is told so first. Asked with the start's own
    // VICTORY_ADAPTER (a `--set` or menu one reaches only the game), else the launcher's,
    // which is kept (`KEPT`) when the settings name none.
    check_shader_model(adapter_asked(o, &menu).or_else(|| std::env::var("VICTORY_ADAPTER").ok()).as_deref())?;
    let wants_dlss = menu
        .iter()
        .rev()
        .find(|(k, _)| k == "VICTORY_MENU_DLSS")
        .map_or(o.dlss.as_str(), |(_, v)| v.as_str())
        != "off";
    if wants_dlss && streamline_dir(&here).is_none() {
        offer_dlss();
    }
    let streamline = streamline_dir(&here);
    let (mut s, series_s) = settings(o, &menu, streamline.as_deref());
    // Ray Reconstruction on (`--ray-reconstruction`, or F1's row in the menu's file) with
    // DLSS: its two NVIDIA files, where the folder this start loads from lacks them.
    if let Some(folder) = rr_missing_from(&s) {
        bring_rr(&folder);
    }
    // FSR 3 made ready: AMD's files, asked for only where they would be used (FSR 3 chosen,
    // or a card without DLSS Frame Generation).
    if s.contains_key("VICTORY_FSR_FRAMEGEN") {
        if fidelityfx_dir(&here).is_none() {
            let chosen = s.get("VICTORY_MENU_FG_TYPE").is_some_and(|t| t == "fsr");
            let card = victory_hle::streamline::adapter_name().unwrap_or_default();
            if chosen || !victory_hle::streamline::dlss_framegen_card(&card) {
                offer_fsr(if chosen { "" } else { &card });
            }
        }
        if let Some(dir) = fidelityfx_dir(&here) {
            s.insert("VICTORY_FIDELITYFX_DIR".to_owned(), dir.to_string_lossy().into_owned());
        }
    }
    // MFG Unlocker (F1, MFG UNLOCKER): DLSS frame generation on RTX 20 and 30 cards. Asked once
    // on such a card with DLSS on, where the choice was never made and no mod DLL is beside us.
    let mods = mod_dlls(&here);
    if s.contains_key("VICTORY_DLSS")
        && !menu.iter().any(|(k, _)| k == "VICTORY_MFG_UNLOCKER")
        && !s.contains_key("VICTORY_MFG_UNLOCKER")
        && mods.is_empty()
        && let Some(card) = victory_hle::streamline::adapter_name().filter(|c| older_rtx(c))
        && offer_mfg(&card, &menu_file)
    {
        s.insert("VICTORY_MFG_UNLOCKER".to_owned(), "1".to_owned());
    }
    if s.get("VICTORY_MFG_UNLOCKER").is_some_and(|v| v == "1")
        && let Some(dll) = mfg_dll()
    {
        s.insert("VICTORY_MFG_UNLOCKER_DLL".to_owned(), dll.to_string_lossy().into_owned());
    }
    // The first start of this victory.exe (no mark for its bytes yet): the game plays a little
    // and starts again by itself (crates\victory-gpu\src\host\menu.rs, `warmup`), since a new
    // exe's first run stays at about 14 fps. `--set VICTORY_WARMUP_RESTART=0`: not done.
    if !s.contains_key("VICTORY_WARMUP_RESTART")
        && let Some(mark) = warmup_mark(&home, &program)
        && !mark.exists()
    {
        println!("First start of this version of victory.exe: the game restarts by itself {WARMUP_SECONDS} seconds after it");
        println!("loads into the game (press A at the title screen), once (a new version's first run otherwise stays at about 14 fps).");
        s.insert("VICTORY_WARMUP_RESTART".to_owned(), WARMUP_SECONDS.to_string());
        s.insert("VICTORY_WARMUP_MARK".to_owned(), mark.to_string_lossy().into_owned());
    }
    // Where the menu saves, and how it starts the title again: with this start's options and
    // `--set` switches (`carried`). With the executable alone, a restart was a plain start:
    // the warm-up restart of a launcher's start came back with 54 switches for 89 (DLSS
    // quality for performance, a window for fullscreen, no pieces, send thread or sampler
    // table switch; 2026-11-27), and so did every "SAVE AND RESTART".
    for (entry, why) in o.more.iter().filter_map(|entry| left_behind(entry).map(|why| (entry, why))) {
        println!("--set {entry:?} is not kept at a restart from the F1 menu: {why}.");
    }
    s.insert("VICTORY_MENU_FILE".to_owned(), menu_file.to_string_lossy().into_owned());
    s.insert("VICTORY_MENU_PLAY".to_owned(), program.to_string_lossy().into_owned());
    // The restart's console starts in the folder this start was made in (menu.rs, `restart`),
    // not the one the title may move to (`SetCurrentDirectoryA`): a relative `VICTORY_CONFIG`
    // is read from there again (upstream PR 563 by ghptc). No folder to name (it was removed
    // under us): the new console starts in the game process's folder, as before.
    match std::env::current_dir() {
        Ok(cwd) => drop(s.insert("VICTORY_MENU_CWD".to_owned(), cwd.to_string_lossy().into_owned())),
        Err(_) => drop(s.remove("VICTORY_MENU_CWD")),
    }
    // The picture this start resolved, handed on as the restart's `--res`, and the menu's
    // lines `--set` went over, as the restart's `--menu-had`.
    let res = s.get("VICTORY_MENU_RES").cloned().unwrap_or_else(|| o.res.clone());
    let had = lost_to_set(o, &menu);
    s.insert("VICTORY_MENU_ARGS".to_owned(), format!("play {}{}", quoted(&exe.to_string_lossy()), carried(o, &res, &had)));
    let log = log_file(&home.join("logs"))?;
    let console = if series_s { "series-s" } else { "series-x" };
    let line: Vec<String> = s.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let mods_line = if mods.is_empty() {
        String::new()
    } else {
        println!("Beside this program, loaded in its place by Windows: {} (a mod, e.g. MFG Unlocker).", mods.join(", "));
        format!("# beside victory.exe (mods, loaded instead of Windows' own): {}\n", mods.join(" "))
    };
    // Windows' build under the switches: a player's log says which Windows the run had
    // (an issue named none), left out when Windows does not say.
    let windows_line = crate::windows_build().map_or(String::new(), |build| format!("# windows build {build}\n"));
    std::fs::write(&log, format!("# console={console} build=release switches: {}\n{windows_line}{mods_line}", line.join(" ")))
        .with_context(|| format!("writing {}", log.display()))?;
    println!("Log: {}", log.display());
    s.insert("VICTORY_LOG_FILE".to_owned(), log.to_string_lossy().into_owned());

    put(&s);
    note_left_behind(&home);
    Ok(Ready { exe, series_s })
}

/// With `VICTORY_HOME` set: what starts from before it was kept wrote to
/// `%LOCALAPPDATA%\victory`, said once here (nothing is moved). The saves
/// there are read while the home has none of its own (`Config::resolve`);
/// the caches are not, since a home elsewhere is for a full C: drive.
/// Read after the environment is the title's, so it is what `run` sees.
fn note_left_behind(home: &Path) {
    let Ok(cfg) = victory_core::Config::load() else {
        // `run` says what is wrong with the config file.
        return;
    };
    if let Some(before) = victory_core::config::left_behind("data")
        && cfg.data_dir == before
    {
        println!(
            "Saves: read from {} (written there before VICTORY_HOME was kept); moving that folder to {} makes {} complete.",
            before.display(),
            home.join("data").display(),
            home.display()
        );
    }
    if let Some(before) = victory_core::config::left_behind("cache")
        && cfg.cache_dir == home.join("cache")
    {
        println!(
            "Caches: {} is no longer read with VICTORY_HOME set; moving it to {} saves translating the shaders again.",
            before.display(),
            cfg.cache_dir.display()
        );
    }
}

/// After a start that went wrong in a window of its own (a double click):
/// the text stays until a key is pressed.
pub(crate) fn hold_window() {
    if std::io::stdin().is_terminal() {
        print!("Press Enter to close this window.");
        let _ = std::io::stdout().flush();
        let _ = std::io::stdin().read_line(&mut String::new());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> Play {
        Play {
            exe: None,
            series_s: false,
            res: "1440".to_owned(),
            dlss: "quality".to_owned(),
            ray_reconstruction: false,
            framegen: None,
            no_framegen_ready: false,
            fg_type: "auto".to_owned(),
            fps: 1000,
            hdr: false,
            hdr_white: None,
            more: Vec::new(),
            preload: false,
            restarted: false,
            menu_had: Vec::new(),
        }
    }

    #[test]
    fn a_plain_start_is_the_launchers() {
        let dir = Path::new(r"C:\nvidia");
        let (s, series_s) = settings(&options(), &[], Some(dir));
        assert!(!series_s);
        for (k, v) in SETTINGS {
            assert_eq!(s.get(*k).map(String::as_str), Some(*v), "{k}");
        }
        let get = |k: &str| s.get(k).map(String::as_str);
        assert_eq!(get("VICTORY_NATIVE_1440P"), Some("1"));
        assert_eq!((get("VICTORY_DLSS"), get("VICTORY_DLSS_MODE")), (Some("1"), Some("quality")));
        assert_eq!(get("VICTORY_STREAMLINE_DIR"), Some(r"C:\nvidia"));
        // frame generation ready, off, with a little memory held back for it
        assert_eq!((get("VICTORY_FRAMEGEN"), get("VICTORY_FRAMEGEN_X")), (Some("1"), Some("0")));
        assert_eq!(get("VICTORY_TEXTURE_ROOM_PERCENT"), Some("86"));
        assert_eq!(get("VICTORY_FRAME_INTERVAL_US"), Some("1000"));
        assert_eq!((get("VICTORY_MENU_DLSS"), get("VICTORY_MENU_FRAMEGEN")), (Some("quality"), Some("0")));
        assert_eq!((get("VICTORY_MENU_CONSOLE"), get("VICTORY_MENU_FPS")), (Some("series-x"), Some("1000")));
    }

    #[test]
    fn without_nvidias_files_there_is_no_dlss() {
        let (s, _) = settings(&options(), &[], None);
        let get = |k: &str| s.get(k).map(String::as_str);
        assert!(!s.contains_key("VICTORY_DLSS") && !s.contains_key("VICTORY_FRAMEGEN"));
        assert_eq!(get("VICTORY_MENU_DLSS"), Some("off"));
        // FSR 3 frame generation is made ready instead (the layer says whether it can run)
        assert_eq!((get("VICTORY_FSR_FRAMEGEN"), get("VICTORY_FRAMEGEN_X")), (Some("1"), Some("0")));
        assert_eq!(get("VICTORY_TEXTURE_ROOM_PERCENT"), Some("86"));
        assert_eq!(get("VICTORY_MENU_FG_TYPE"), Some("auto"));
    }

    #[test]
    fn fsr_chosen_leaves_dlss_frame_generation_unasked() {
        let mut o = options();
        o.framegen = Some(3);
        let menu = parse_menu("VICTORY_MENU_FG_TYPE=fsr\r\n");
        let (s, _) = settings(&o, &menu, Some(Path::new("x")));
        let get = |k: &str| s.get(k).map(String::as_str);
        assert_eq!((get("VICTORY_DLSS"), get("VICTORY_FRAMEGEN")), (Some("1"), None));
        assert_eq!((get("VICTORY_FSR_FRAMEGEN"), get("VICTORY_FRAMEGEN_X")), (Some("1"), Some("3")));
        assert_eq!((get("VICTORY_MENU_FG_TYPE"), get("VICTORY_MENU_FRAMEGEN")), (Some("fsr"), Some("3")));
        // dlss: no FSR 3
        o.fg_type = "dlss".to_owned();
        let (s, _) = settings(&o, &[], Some(Path::new("x")));
        assert_eq!((s.get("VICTORY_FRAMEGEN").map(String::as_str), s.get("VICTORY_FSR_FRAMEGEN")), (Some("1"), None));
    }

    #[test]
    fn what_the_menu_saved_goes_over_the_options() {
        let menu = parse_menu(
            "# Saved by the F1 menu\r\nVICTORY_MENU_FRAMEGEN=6\r\nVICTORY_MENU_CONSOLE=series-s\r\n\
             VICTORY_MENU_DLSS=performance\r\nVICTORY_MENU_FPS=60\r\nVICTORY_BVH_BUILDER=\r\n\
             VICTORY_AMBIENT=0.5\r\nVICTORY_EARLY_DEPTH=\r\nnot a setting=1\r\n",
        );
        let (s, series_s) = settings(&options(), &menu, Some(Path::new("x")));
        let get = |k: &str| s.get(k).map(String::as_str);
        assert!(series_s);
        // the Series S profile has no picture size of its own
        assert_eq!(get("VICTORY_NATIVE_1440P"), None);
        assert_eq!((get("VICTORY_DLSS_MODE"), get("VICTORY_FRAMEGEN_X")), (Some("performance"), Some("6")));
        assert_eq!(get("VICTORY_TEXTURE_ROOM_PERCENT"), Some("80"));
        assert_eq!(get("VICTORY_FRAME_INTERVAL_US"), Some("16667"));
        // a switch with a value is set, an empty one unset; the menu's own choices are not switches
        assert_eq!((get("VICTORY_AMBIENT"), get("VICTORY_EARLY_DEPTH")), (Some("0.5"), None));
        assert_eq!(get("VICTORY_BVH_BUILDER"), None);
        assert_eq!(get("VICTORY_MENU_FRAMEGEN"), Some("6"));
    }

    #[test]
    fn options_and_set_are_applied() {
        let mut o = options();
        (o.res, o.dlss, o.framegen, o.fps) = ("1080to1440".to_owned(), "off".to_owned(), Some(4), 30);
        o.more = vec!["VICTORY_AMBIENT=0".to_owned(), "VICTORY_NEW = 2".to_owned()];
        let (s, _) = settings(&o, &[], Some(Path::new("x")));
        let get = |k: &str| s.get(k).map(String::as_str);
        assert_eq!((get("VICTORY_RENDER_1080P"), get("VICTORY_NATIVE_1440P")), (Some("1"), None));
        // no DLSS, so no frame generation either
        assert_eq!((get("VICTORY_DLSS"), get("VICTORY_FRAMEGEN")), (None, None));
        assert_eq!(get("VICTORY_FRAME_INTERVAL_US"), Some("33333"));
        assert_eq!((get("VICTORY_AMBIENT"), get("VICTORY_NEW")), (Some("0"), Some("2")));
    }

    /// Ray Reconstruction is asked for only with DLSS on and NVIDIA's folder there; what F1
    /// saved goes over the option either way, and `--set` over both.
    #[test]
    fn ray_reconstruction_rides_on_dlss() {
        let dir = Path::new("x");
        let rr = |o: &Play, menu: &str, dir: Option<&Path>| settings(o, &parse_menu(menu), dir).0.get("VICTORY_DLSS_RR").cloned();
        let mut o = options();
        // not asked for: no switch
        assert_eq!(rr(&o, "", Some(dir)), None);
        o.ray_reconstruction = true;
        assert_eq!(rr(&o, "", Some(dir)).as_deref(), Some("1"));
        // no folder with NVIDIA's files, or DLSS off (the option, or F1's choice): none either
        assert_eq!(rr(&o, "", None), None);
        assert_eq!(rr(&o, "VICTORY_MENU_DLSS=off\r\n", Some(dir)), None);
        let mut off = o.clone();
        off.dlss = "off".to_owned();
        assert_eq!(rr(&off, "", Some(dir)), None);
        // F1's row saved off takes the option back; saved on, it needs no option
        assert_eq!(rr(&o, "VICTORY_DLSS_RR=\r\n", Some(dir)), None);
        assert_eq!(rr(&options(), "VICTORY_DLSS_RR=1\r\n", Some(dir)).as_deref(), Some("1"));
        // `--set` over what the menu saved
        o.more = vec!["VICTORY_DLSS_RR=1".to_owned()];
        assert_eq!(rr(&o, "VICTORY_DLSS_RR=\r\n", Some(dir)).as_deref(), Some("1"));
    }

    /// The two files are looked for in the folder the start loads NVIDIA's files from, and
    /// only at a start that asks for Ray Reconstruction with DLSS on.
    #[test]
    fn ray_reconstructions_files_are_missed_only_where_it_is_on() {
        let dir = std::env::temp_dir().join(format!("victory-rr-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let other = dir.join("other");
        std::fs::create_dir_all(&other).unwrap();
        let mut o = options();
        // off: nothing is missed, whatever the folder holds
        assert_eq!(rr_missing_from(&settings(&o, &[], Some(&dir)).0), None);
        o.ray_reconstruction = true;
        let (s, _) = settings(&o, &[], Some(&dir));
        assert_eq!(rr_missing_from(&s), Some(dir.clone()));
        // one of the two is not enough
        std::fs::write(dir.join(RR_FILES[0]), b"").unwrap();
        assert!(!has_rr(&dir));
        assert_eq!(rr_missing_from(&s), Some(dir.clone()));
        std::fs::write(dir.join(RR_FILES[1]), b"").unwrap();
        assert!(has_rr(&dir));
        assert_eq!(rr_missing_from(&s), None);
        // F1's row saved on while DLSS is off: the layer leaves it off, and nothing is fetched
        let menu = parse_menu("VICTORY_DLSS_RR=1\r\nVICTORY_MENU_DLSS=off\r\n");
        assert_eq!(rr_missing_from(&settings(&options(), &menu, Some(&other)).0), None);
        // one folder under two spellings is one folder; another is not
        assert!(same_folder(&dir, &other.join("..")));
        assert!(!same_folder(&dir, &other));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// AMD's files are offered only to cards without DLSS Frame Generation (or FSR 3 chosen).
    #[test]
    fn cards_with_dlss_frame_generation() {
        use victory_hle::streamline::dlss_framegen_card as fg;
        assert!(fg("NVIDIA GeForce RTX 5070") && fg("NVIDIA GeForce RTX 4070 SUPER") && fg("NVIDIA GeForce RTX 5090 Laptop GPU"));
        assert!(!fg("NVIDIA GeForce RTX 3080 Ti") && !fg("NVIDIA GeForce RTX 2060") && !fg("NVIDIA GeForce GTX 1080"));
        assert!(!fg("AMD Radeon RX 7900 XTX") && !fg("Intel(R) Arc(TM) A770 Graphics") && !fg(""));
        // Workstation cards: the name says the generation, not the number (upstream issue 312).
        assert!(fg("NVIDIA RTX PRO 4000 Blackwell SFF Edition") && fg("NVIDIA RTX PRO 6000 Blackwell Workstation Edition"));
        assert!(fg("NVIDIA RTX 2000 Ada Generation") && fg("NVIDIA RTX 6000 Ada Generation") && fg("NVIDIA RTX 3500 Ada Generation Laptop GPU"));
        assert!(!fg("Quadro RTX 5000") && !fg("NVIDIA Quadro RTX 4000") && !fg("NVIDIA RTX A4500") && !fg("NVIDIA RTX A500 Laptop GPU"));
        assert!(fg("NVIDIA GeForce RTX4070") && !fg("NVIDIA GeForce RTX3080"));
    }

    #[test]
    fn rtx_generations_from_names() {
        use victory_hle::streamline::rtx_generation as rg;
        assert_eq!(rg("NVIDIA GeForce RTX 3070"), Some((30, false)));
        assert_eq!(rg("NVIDIA GeForce RTX 5090 Laptop GPU"), Some((50, false)));
        assert_eq!(rg("NVIDIA RTX PRO 4000 Blackwell SFF Edition"), Some((50, true)));
        assert_eq!(rg("NVIDIA RTX 2000E Ada Generation"), Some((40, true)));
        assert_eq!(rg("NVIDIA RTX A2000 12GB"), Some((30, true)));
        assert_eq!(rg("Quadro RTX 8000"), Some((20, true)));
        // Written with no space after RTX: still the number after it.
        assert_eq!((rg("NVIDIA GeForce RTX4090"), rg("NVIDIA GEFORCE RTX3060-TI")), (Some((40, false)), Some((30, false))));
        assert_eq!((rg("NVIDIA GeForce GTX 1080"), rg("AMD Radeon RX 7900 XTX"), rg("")), (None, None, None));
    }

    /// MFG Unlocker is offered only to RTX 20 and 30 cards.
    #[test]
    fn cards_offered_mfg_unlocker() {
        assert!(older_rtx("NVIDIA GeForce RTX 3080 Ti") && older_rtx("NVIDIA GeForce RTX 2060 SUPER") && older_rtx("NVIDIA GeForce RTX 3050 Laptop GPU"));
        assert!(!older_rtx("NVIDIA GeForce RTX 5070") && !older_rtx("NVIDIA GeForce RTX 4090") && !older_rtx("NVIDIA GeForce GTX 1080"));
        assert!(!older_rtx("NVIDIA RTX A2000") && !older_rtx("AMD Radeon RX 7900 XTX") && !older_rtx(""));
        assert!(!older_rtx("NVIDIA RTX 2000 Ada Generation") && !older_rtx("NVIDIA RTX 3500 Ada Generation Laptop GPU"));
        assert!(!older_rtx("NVIDIA RTX PRO 2000 Blackwell") && !older_rtx("Quadro RTX 5000"));
        assert!(older_rtx("NVIDIA GeForce RTX3080") && !older_rtx("NVIDIA GeForce RTX4070"));
    }

    /// A kept name is kept however its case was stored; other switches go.
    #[test]
    fn play_keeps_the_storage_paths_when_resetting_switches() {
        for name in ["VICTORY_HOME", "VICTORY_Home", "VICTORY_CACHE_DIR", "VICTORY_DATA_DIR", "VICTORY_adapter"] {
            assert!(!stale_switch(name), "{name}");
        }
        assert!(stale_switch("VICTORY_PRELOAD"));
        assert!(stale_switch("VICTORY_LOG_FILE"));
        assert!(!stale_switch("PATH") && !stale_switch("victory_preload"));
    }

    #[test]
    fn the_wide_picture_sets_the_display_size() {
        let mut o = options();
        o.res = "wide".to_owned();
        let (s, _) = settings(&o, &[], Some(Path::new("x")));
        let get = |k: &str| s.get(k).map(String::as_str);
        assert_eq!((get("VICTORY_NATIVE_1440P"), get("VICTORY_DISPLAY_WIDE")), (Some("1"), Some("5120x1440")));
        assert_eq!((get("VICTORY_MENU_RES"), get("VICTORY_RENDER_1080P")), (Some("wide"), None));
        // the Series S profile has no picture size of its own, wide included
        o.series_s = true;
        let (s, _) = settings(&o, &[], Some(Path::new("x")));
        assert_eq!((s.get("VICTORY_DISPLAY_WIDE"), s.get("VICTORY_NATIVE_1440P")), (None, None));
        // nor a wide size given by hand, which would end the start (run.rs)
        o.more = vec!["VICTORY_DISPLAY_WIDE=3440x1440".to_owned()];
        let (s, series_s) = settings(&o, &[], Some(Path::new("x")));
        assert!(series_s && !s.contains_key("VICTORY_DISPLAY_WIDE"));
        // and with Series S chosen in F1, at a start and at a restart that hands the size on
        let mut o = options();
        o.more = vec!["VICTORY_DISPLAY_WIDE=3440x1440".to_owned()];
        let series_s_saved = parse_menu("VICTORY_MENU_CONSOLE=series-s\r\n");
        for restarted in [false, true] {
            o.restarted = restarted;
            let (s, series_s) = settings(&o, &series_s_saved, Some(Path::new("x")));
            assert!(series_s && !s.contains_key("VICTORY_DISPLAY_WIDE"));
        }
        // the Series X profile keeps it
        let (s, _) = settings(&o, &[], Some(Path::new("x")));
        assert_eq!(s.get("VICTORY_DISPLAY_WIDE").map(String::as_str), Some("3440x1440"));
        // the picture the F1 menu saved is accepted too
        let menu = parse_menu("VICTORY_MENU_RES=wide\r\n");
        let (s, _) = settings(&options(), &menu, Some(Path::new("x")));
        assert_eq!(s.get("VICTORY_DISPLAY_WIDE").map(String::as_str), Some("5120x1440"));
        // and 21:9, from the command line or the menu
        let mut o = options();
        o.res = "ultrawide".to_owned();
        let (s, _) = settings(&o, &[], Some(Path::new("x")));
        let get = |k: &str| s.get(k).map(String::as_str);
        assert_eq!((get("VICTORY_NATIVE_1440P"), get("VICTORY_DISPLAY_WIDE")), (Some("1"), Some("3440x1440")));
        let menu = parse_menu("VICTORY_MENU_RES=ultrawide\r\n");
        let (s, _) = settings(&options(), &menu, Some(Path::new("x")));
        assert_eq!(s.get("VICTORY_DISPLAY_WIDE").map(String::as_str), Some("3440x1440"));
    }

    /// `VICTORY_HOME` stays in the environment like the two folders it stands
    /// in for. Cleared with the rest, a player who moved the folder off a full
    /// drive gets the caches back on that drive and starts without the saves.
    /// The named card (`VICTORY_ADAPTER`) stays as well.
    #[test]
    fn the_home_folder_is_kept_with_the_cache_and_data_folders() {
        for name in ["VICTORY_HOME", "VICTORY_ADAPTER", "VICTORY_CACHE_DIR", "VICTORY_DATA_DIR"] {
            assert!(KEPT.contains(&name), "{name} is cleared before the title's folders are worked out");
        }
    }

    /// The words of a line as Windows PowerShell reads them: split at spaces
    /// outside single quotes, a doubled quote inside them being one.
    fn words(line: &str) -> Vec<String> {
        let (mut out, mut word, mut inside, mut any) = (Vec::new(), String::new(), false, false);
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\'' if inside && chars.peek() == Some(&'\'') => {
                    chars.next();
                    word.push('\'');
                }
                '\'' => (inside, any) = (!inside, true),
                ' ' if !inside => {
                    if any || !word.is_empty() {
                        out.push(std::mem::take(&mut word));
                    }
                    any = false;
                }
                c => word.push(c),
            }
        }
        assert!(!inside, "a quote is left open in {line}");
        if any || !word.is_empty() {
            out.push(word);
        }
        out
    }

    /// What a start reads its options with, around `Play` alone.
    #[derive(clap::Parser)]
    struct Line {
        #[command(flatten)]
        play: Play,
    }

    /// `carried`'s text read back as the restarted start reads it.
    fn read_back(o: &Play) -> Play {
        use clap::Parser;
        Line::try_parse_from(std::iter::once("victory".to_owned()).chain(words(&carried(o, &o.res, &o.menu_had)))).unwrap().play
    }

    /// The restart's line, read back by the parser a start is read by, is the start's options
    /// again, without the entries PowerShell cannot hand on and the warm-up's seconds.
    #[test]
    fn a_restart_is_given_the_starts_options() {
        let mut o = options();
        (o.res, o.dlss, o.framegen, o.fps, o.fg_type) = ("wide".to_owned(), "balanced".to_owned(), Some(6), 144, "fsr".to_owned());
        o.preload = true;
        o.more = [
            "VICTORY_HDR=1",
            "VICTORY_LEAVE_OUT=a,b",
            "VICTORY_X=it's",
            "VICTORY_WARMUP_RESTART=20",
            "VICTORY_WARMUP_RESTART=0",
            "VICTORY_FOLDER=C:\\a b\\",
            "VICTORY_QUOTE=a\"b",
            "VICTORY_LINES=a\nb",
            "-VICTORY_DASH=1",
            "no value",
            "",
        ]
        .map(str::to_owned)
        .to_vec();
        let read = read_back(&o);
        assert_eq!((read.res, read.dlss, read.framegen), (o.res.clone(), o.dlss.clone(), o.framegen));
        assert_eq!((read.fps, read.fg_type), (o.fps, o.fg_type.clone()));
        assert!(read.restarted && !read.series_s && !read.no_framegen_ready && !read.preload);
        assert_eq!(read.more, ["VICTORY_HDR=1", "VICTORY_LEAVE_OUT=a,b", "VICTORY_X=it's", "VICTORY_WARMUP_RESTART=0"]);
        assert!(read.menu_had.is_empty());
        // every entry left behind has its reason, which `prepare` prints
        assert_eq!(o.more.iter().filter(|m| left_behind(m).is_some()).count(), o.more.len() - read.more.len());
        // the two options without a value, and a restart of a restart
        (o.series_s, o.no_framegen_ready, o.framegen, o.restarted) = (true, true, None, true);
        o.more.clear();
        let read = read_back(&o);
        assert!(read.restarted && read.series_s && read.no_framegen_ready && read.framegen.is_none() && read.more.is_empty());
        // the menu's lines `--set` went over, an empty value among them, by the same rules
        o.menu_had = ["VICTORY_HDR=", "VICTORY_X=it's", "VICTORY_FOLDER=C:\\a b\\"].map(str::to_owned).to_vec();
        assert_eq!(read_back(&o).menu_had, ["VICTORY_HDR=", "VICTORY_X=it's"]);
        // a start's own line does not have the option, and `--help` does not show it
        use clap::{CommandFactory, Parser};
        assert!(!Line::try_parse_from(["victory"]).unwrap().play.restarted);
        assert!(!Line::command().render_long_help().to_string().contains("restarted"));
        assert!(!Line::command().render_long_help().to_string().contains("menu-had"));
    }

    /// PowerShell ends a single-quoted string at a typographic quote too.
    #[test]
    fn every_quote_powershell_knows_is_doubled() {
        assert_eq!(quoted("C:\\games\\title.exe"), "'C:\\games\\title.exe'");
        assert_eq!(quoted("it's"), "'it''s'");
        assert_eq!(
            quoted("a\u{2018}b\u{2019}c\u{201A}d\u{201B}"),
            "'a\u{2018}\u{2018}b\u{2019}\u{2019}c\u{201A}\u{201A}d\u{201B}\u{201B}'"
        );
        assert_eq!(words(&quoted("it's a b")), ["it's a b"]);
    }

    /// At a restart from the menu, what the menu saved goes over the `--set` switches handed
    /// on from the first start; at a start, `--set` still goes over the menu's file.
    #[test]
    fn at_a_restart_the_menu_goes_over_set() {
        let mut o = options();
        o.restarted = true;
        o.more = ["VICTORY_HDR=1", "VICTORY_FULLSCREEN=1", "VICTORY_DISPLAY_WIDE=3840x1440"].map(str::to_owned).to_vec();
        let menu = parse_menu("VICTORY_HDR=\r\nVICTORY_MENU_DLSS=performance\r\n");
        let (s, _) = settings(&o, &menu, Some(Path::new("x")));
        let get = |k: &str| s.get(k).map(String::as_str);
        assert_eq!((get("VICTORY_HDR"), get("VICTORY_FULLSCREEN")), (None, Some("1")));
        assert_eq!((get("VICTORY_DLSS_MODE"), get("VICTORY_DISPLAY_WIDE")), (Some("performance"), Some("3840x1440")));
        // a picture chosen in F1 takes the place of the wide size handed on
        let chosen = parse_menu("VICTORY_HDR=\r\nVICTORY_MENU_DLSS=performance\r\nVICTORY_MENU_RES=4k\r\n");
        let (s, _) = settings(&o, &chosen, Some(Path::new("x")));
        assert_eq!((s.get("VICTORY_DISPLAY_WIDE"), s.get("VICTORY_MENU_RES").map(String::as_str)), (None, Some("4k")));
        let (s, _) = settings(&o, &parse_menu("VICTORY_MENU_RES=wide\r\n"), Some(Path::new("x")));
        assert_eq!(s.get("VICTORY_DISPLAY_WIDE").map(String::as_str), Some("5120x1440"));
        // the picture handed on, in the file since the first start: the wide size by hand kept
        let (s, _) = settings(&o, &parse_menu("VICTORY_MENU_RES=1440\r\n"), Some(Path::new("x")));
        assert_eq!(s.get("VICTORY_DISPLAY_WIDE").map(String::as_str), Some("3840x1440"));
        // a line the file had at the first start, which `--set` went over there: as it was,
        // `--set` still wins (handed on again); changed in F1 since, the menu wins (not handed on)
        o.menu_had = vec!["VICTORY_HDR=".to_owned(), "VICTORY_FULLSCREEN=0".to_owned()];
        let (s, _) = settings(&o, &menu, Some(Path::new("x")));
        assert_eq!(s.get("VICTORY_HDR").map(String::as_str), Some("1"));
        assert_eq!(lost_to_set(&o, &menu), ["VICTORY_HDR="]);
        let changed = parse_menu("VICTORY_HDR=0\r\n");
        let (s, _) = settings(&o, &changed, Some(Path::new("x")));
        assert_eq!(s.get("VICTORY_HDR").map(String::as_str), Some("0"));
        assert!(lost_to_set(&o, &changed).is_empty());
        // a line handed on whose `--set` was not: the file's line applies
        o.more.retain(|m| !m.starts_with("VICTORY_HDR="));
        let (s, _) = settings(&o, &menu, Some(Path::new("x")));
        assert_eq!(s.get("VICTORY_HDR"), None);
        o.more.push("VICTORY_HDR=1".to_owned());
        o.menu_had.clear();
        // a start that is no restart: `--set` over the file, the wide size by hand kept
        o.restarted = false;
        let (s, _) = settings(&o, &chosen, Some(Path::new("x")));
        let get = |k: &str| s.get(k).map(String::as_str);
        assert_eq!((get("VICTORY_HDR"), get("VICTORY_FULLSCREEN")), (Some("1"), Some("1")));
        assert_eq!((get("VICTORY_DLSS_MODE"), get("VICTORY_DISPLAY_WIDE")), (Some("performance"), Some("3840x1440")));
        // and the file's line `--set` went over is what the restart is handed (the menu's own
        // choices are not switches)
        assert_eq!(lost_to_set(&o, &chosen), ["VICTORY_HDR="]);
    }

    /// The card the shader model probe is asked about is the one the settings give the game,
    /// at a start and at a restart, from `--set`, the file, both, or neither.
    #[test]
    fn the_probe_asks_the_settings_card() {
        let files = ["", "VICTORY_ADAPTER=file\r\n", "VICTORY_ADAPTER=\r\n"];
        let sets: [&[&str]; 4] = [&[], &["VICTORY_ADAPTER=set"], &["VICTORY_ADAPTER="], &["VICTORY_ADAPTER=a", " VICTORY_ADAPTER = b "]];
        let hads: [&[&str]; 3] = [&[], &["VICTORY_ADAPTER=file"], &["VICTORY_ADAPTER="]];
        for restarted in [false, true] {
            for file in files {
                for set in sets {
                    for had in hads {
                        let mut o = options();
                        o.restarted = restarted;
                        o.more = set.iter().map(|s| (*s).to_owned()).collect();
                        o.menu_had = had.iter().map(|s| (*s).to_owned()).collect();
                        let menu = parse_menu(file);
                        let (s, _) = settings(&o, &menu, Some(Path::new("x")));
                        let case = format!("restarted={restarted} file={file:?} set={set:?} had={had:?}");
                        assert_eq!(adapter_asked(&o, &menu), s.get("VICTORY_ADAPTER").cloned(), "{case}");
                    }
                }
            }
        }
    }

    #[test]
    fn hdr_is_an_option_the_menu_and_set_go_over() {
        // not asked: no HDR switch at all
        let (s, _) = settings(&options(), &[], Some(Path::new("x")));
        assert_eq!((s.get("VICTORY_HDR"), s.get("VICTORY_HDR_WHITE")), (None, None));
        let mut o = options();
        (o.hdr, o.hdr_white) = (true, Some(160));
        let (s, _) = settings(&o, &[], Some(Path::new("x")));
        let get = |k: &str| s.get(k).map(String::as_str);
        assert_eq!((get("VICTORY_HDR"), get("VICTORY_HDR_WHITE")), (Some("1"), Some("160")));
        // HDR switched off in F1 (saved empty) and another white saved: the menu wins
        let menu = parse_menu("VICTORY_HDR=\r\nVICTORY_HDR_WHITE=250\r\n");
        let (s, _) = settings(&o, &menu, Some(Path::new("x")));
        let get = |k: &str| s.get(k).map(String::as_str);
        assert_eq!((get("VICTORY_HDR"), get("VICTORY_HDR_WHITE")), (None, Some("250")));
        // `--set` wins over both
        o.more = vec!["VICTORY_HDR=0".to_owned()];
        let menu = parse_menu("VICTORY_HDR=1\r\n");
        let (s, _) = settings(&o, &menu, Some(Path::new("x")));
        assert_eq!(s.get("VICTORY_HDR").map(String::as_str), Some("0"));
    }

    /// Ray Reconstruction, HDR and its paper white are handed on as the options they were,
    /// and left out when they were not given; the menu's file still goes over them.
    #[test]
    fn a_restart_carries_rr_and_hdr() {
        // not given: none of the three in the line, and none read back
        let o = options();
        let line = carried(&o, &o.res, &o.menu_had);
        assert!(!line.contains("--hdr") && !line.contains("--ray-reconstruction"), "{line}");
        let read = read_back(&o);
        assert_eq!((read.hdr, read.hdr_white, read.ray_reconstruction), (false, None, false));
        // given: each read back as it was, beside the rest
        let mut o = options();
        (o.res, o.series_s, o.ray_reconstruction, o.hdr, o.hdr_white) = ("ultrawide".to_owned(), true, true, true, Some(400));
        let read = read_back(&o);
        assert_eq!((read.hdr, read.hdr_white, read.ray_reconstruction), (true, Some(400), true));
        assert!(read.restarted && read.series_s && read.res == "ultrawide");
        assert_eq!((read.dlss.as_str(), read.fps, read.fg_type.as_str()), (DEFAULT_DLSS, DEFAULT_FPS, DEFAULT_FG_TYPE));
        // at the restart, HDR switched off in F1 (saved empty) still wins over `--hdr`
        let (s, _) = settings(&read, &parse_menu("VICTORY_HDR=\r\nVICTORY_HDR_WHITE=250\r\n"), Some(Path::new("x")));
        let get = |k: &str| s.get(k).map(String::as_str);
        assert_eq!((get("VICTORY_HDR"), get("VICTORY_HDR_WHITE")), (None, Some("250")));
    }

    /// A precompile given PLAY.cmd's options translates under the settings
    /// the start with them runs with (`VICTORY_EARLY_DEPTH` is in the key),
    /// HDR, its paper white, Ray Reconstruction and the F1 menu's file among
    /// them.
    #[test]
    fn a_precompile_takes_a_starts_options() {
        use clap::Parser;
        #[derive(Parser)]
        struct AsPlay {
            #[command(flatten)]
            o: Play,
        }
        #[derive(Parser)]
        struct AsPrecompile {
            #[command(flatten)]
            o: Precompile,
        }
        let line = [
            "victory", "--res", "1440", "--dlss", "quality", "--ray-reconstruction", "--fps", "1000", "--hdr",
            "--hdr-white", "250", "--set", "VICTORY_FULLSCREEN=1", "--set", "VICTORY_PIPELINE_SAMPLER_TABLE=1",
            "--set", "VICTORY_PIPELINE_PIECES=1", "--set", "VICTORY_PIPELINE_PIECES_ONLY=graphics",
        ];
        let a = AsPlay::try_parse_from(line).expect("a start's options").o;
        let b = AsPrecompile::try_parse_from(line.iter().copied().chain(["--jobs", "8"])).expect("a precompile's").o;
        // its own options, beside the start's
        assert_eq!(b.jobs, Some(8));
        assert!(!b.shaders_only && !b.every_pipeline);
        // the same settings, those in the cache's key among them, with what
        // the F1 menu saved laid over the options as at the start
        let menu = parse_menu("VICTORY_LOOPS_WAVE=1
VICTORY_HDR_WHITE=300
");
        let nvidia = Some(Path::new("x"));
        let (s, _) = settings(&a, &menu, nvidia);
        assert_eq!(s, settings(&b.play, &menu, nvidia).0);
        let get = |k: &str| s.get(k).map(String::as_str);
        assert_eq!((get("VICTORY_EARLY_DEPTH"), get("VICTORY_PIPELINE_BOOK")), (Some("1"), Some("1")));
        assert_eq!((get("VICTORY_PIPELINE_SAMPLER_TABLE"), get("VICTORY_LOOPS_WAVE")), (Some("1"), Some("1")));
        assert_eq!((get("VICTORY_HDR"), get("VICTORY_HDR_WHITE"), get("VICTORY_DLSS_RR")), (Some("1"), Some("300"), Some("1")));
        assert!(!b.offer && !b.deep);
        // PRECOMPILE.cmd's own flags and PLAY.cmd's question, after the same options
        let c = AsPrecompile::try_parse_from(line.iter().copied().chain(["--offer", "--deep", "--every-pipeline"]))
            .expect("an offer's")
            .o;
        assert!(c.offer && c.deep && c.every_pipeline && !c.shaders_only);
        assert_eq!(s, settings(&c.play, &menu, nvidia).0);
    }

    #[test]
    fn stamps_are_dates() {
        assert_eq!(stamp(0), "19700101-000000");
        assert_eq!(stamp(1_795_753_200), "20261127-042000");
        assert_eq!(stamp(951_782_400), "20000229-000000");
    }
}
