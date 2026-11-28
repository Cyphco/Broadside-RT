//! The G-buffer survey: whether the guide pass's reading of the title's
//! G-buffer ([`super::guides`]) holds in this run, told from numbers the
//! card counts, before Ray Reconstruction is let draw from it.
//!
//! Why. The reading comes from the title's shaders read offline
//! (docs/dlss.md). A wrong one would not fail anywhere: Ray Reconstruction
//! would take garbage normals and draw a picture that is wrong in ways no
//! log shows. So the reading is put to a test the run itself answers: the
//! normals the reading decodes are compared with the surface normals the
//! depth describes, in view space. If the reading is right, one rotation
//! (the camera's, for normals stored in world space; none for view space)
//! takes the one to the other; if it is wrong, no rotation does.
//!
//! The test. A compute pass ([`SOURCE`]) runs over the render, one thread an
//! 8x8 tile, and sums for the surface pixels: for three decodes of the
//! normals target (the reading's own and the other two layouts the reading
//! knows), the 3x3 sums M of the depth's normal g times the decoded normal d
//! and the six sums C of d times itself. The rotation that best takes d to g
//! is R = M * inverse(C) (least squares). Its columns are where the decoded
//! axes land: a rotation has three of length one at right angles. Noise in
//! the depth's normal averages out of M; noise in the decoded one (normal
//! maps) shortens the columns a little, which the bounds allow for. Beside
//! those, the pass counts the sky by the depth's far value, how many
//! reflectance pixels are grey and how many of those are dielectric
//! (at or under code 40), a histogram of the roughness, the albedo's sums and
//! which bits target 0's alpha ever has set and clear: the log line's other
//! numbers, for the docs and for the next reading.
//!
//! The exception to "data the card made stays on the card" (AGENTS.md), and
//! the only read-back of the feature: 1 KB a sample, at most [`SAMPLES`]
//! samples a run, only with `VICTORY_DLSS_RR` on and the survey not switched
//! off. Know your copies:
//! 1. The bytes are on the card: the title's targets and the depth, read
//!    where they are; the pass writes 256 counters into a buffer of ours in
//!    card memory.
//! 2. One hop is added a sample: one buffer copy of 1 KB from that buffer to
//!    a read-back buffer in PC memory, recorded into the title's list behind
//!    the pass. Nothing goes the other way; no pixel leaves the card.
//! 3. The reader is us: a worker of ours (`victory-rr-survey`) maps the
//!    read-back buffer, reads the 1 KB, logs and decides the gate. Nothing
//!    is mapped on a recording thread, and nothing the title runs waits for
//!    it.
//!
//! The gate ([`gate`], [`STATE`]): unconfirmed, Ray Reconstruction does not
//! draw and Super Resolution takes the upscalings; a sample whose own decode
//! fits confirms the reading and Ray Reconstruction draws from the next
//! upscaling; one whose own decode does not fit refutes it, and Ray
//! Reconstruction is off for the run (the warning names the decode that did
//! fit, and the switch that selects it). An undecided sample (too little
//! surface, normals all one way, a fit neither good nor bad) is taken again
//! [`AGAIN`] upscalings later. After the confirmation one more sample is
//! taken [`TURN`] upscalings later: if its R differs from the first by more
//! than [`TURNED`], the camera turned and the normals turned with it, so
//! they are stored in world space.
//!
//! `VICTORY_RR_SURVEY`: unset, the first sample is taken at the
//! [`FIRST_AT`]-th upscaling that has a G-buffer; `<n>`, at the n-th; `0`,
//! no survey: the reading is trusted and Ray Reconstruction draws at once. A
//! diagnostics switch; no F1 row.
//!
//! Threads. [`gate`] and [`record`] run where [`super::guides::make`] runs
//! (inside the work that records the upscaling into the title's list): a
//! few atomics, and one lock of the buffer pair when a sample is recorded.
//! The pass is compiled on the `victory-guides` worker ([`prepare`]), the
//! buffers are made on workers ahead of need, and the counters are read on
//! `victory-rr-survey`.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use super::guides::{self, Normals, Pass, Reading};
use crate::host::HostList;

/// Samples a run at most.
const SAMPLES: u32 = 8;
/// The counters: 256 words of 32 bits.
const WORDS: usize = 256;
const BYTES: u64 = (WORDS * 4) as u64;
/// The upscaling with a G-buffer the first sample is taken at, by default.
const FIRST_AT: u64 = 60;
/// Upscalings after an undecided sample before the next.
const AGAIN: u64 = 300;
/// Upscalings after the confirmation before the sample that tells whether
/// the camera turned the fit.
const TURN: u64 = 1200;
/// How often the worker looks at the read-back buffer, and for how long.
const POLL: Duration = Duration::from_millis(100);
const WAIT: Duration = Duration::from_secs(30);
/// Fixed point of the sums: a product of two components times 64, rounded
/// per tile, two's complement.
const FIXED: f64 = 64.0;
/// Below this share of surface pixels a sample decides nothing (a menu, a
/// sky, a close wall).
const SURFACE_SHARE: f64 = 0.15;
/// The least pixels a fit is made from.
const FITTED_LEAST: u64 = 4096;
/// The smallest eigenvalue of C over its pixel count below which the decoded
/// normals do not span three directions (normals all one way leave a
/// rotation about that way untold). A floor and its walls give about 0.1.
const SPREAD: f64 = 0.02;
/// The R of the turn sample differs from the first by more than this
/// (Frobenius): the fit turned with the camera.
const TURNED: f64 = 0.15;
/// Why Super Resolution takes the upscaling while the gate is shut.
pub(super) const NOT_CONFIRMED: &str = "the G-buffer reading is not confirmed yet (the survey line says when)";

// Where each counter is in the 256 words; the shader is given the same
// numbers as defines ([`layout`]).
const W_TILES: usize = 0;
const W_SURFACE: usize = 1;
const W_SKY: usize = 2;
const W_FITTED: usize = 3;
/// Reflectance pixels with r, g and b within one code, and of those the ones
/// at or under code 40.
const W_GREY: usize = 4;
const W_DARK: usize = 5;
/// Target 0's alpha bits ever set, and ever clear (OR of the complement).
const W_ALPHA_SET: usize = 6;
const W_ALPHA_CLEAR: usize = 7;
/// Eight bins of the roughness as read.
const W_ROUGHNESS: usize = 8;
/// The albedo's r, g, b sums, in codes (times 255).
const W_ALBEDO: usize = 16;
/// The three decodes' sums, [`FIT_WORDS`] each: M row by row (9), then C's
/// xx, yy, zz, xy, xz, yz.
const W_FIT: usize = 32;
const FIT_WORDS: usize = 16;

/// The gate's states ([`STATE`]).
const UNCONFIRMED: u8 = 0;
const CONFIRMED: u8 = 1;
const REFUTED: u8 = 2;
/// Whether Ray Reconstruction may draw from the reading.
static STATE: AtomicU8 = AtomicU8::new(UNCONFIRMED);
/// Upscalings that had a G-buffer, counted by [`gate`].
static SEEN: AtomicU64 = AtomicU64::new(0);
/// The [`SEEN`] count from which the next sample is due (`u64::MAX`: none).
static DUE: AtomicU64 = AtomicU64::new(u64::MAX);
/// A sample is recorded and its counters are not read yet.
static BUSY: AtomicBool = AtomicBool::new(false);
/// Samples recorded so far.
static TAKEN: AtomicU32 = AtomicU32::new(0);
/// The survey pass (None: it could not be built).
static PASS: OnceLock<Option<Pass>> = OnceLock::new();
/// The order of the three decodes, the reading's own first.
static DECODES: OnceLock<[Normals; 3]> = OnceLock::new();
/// The next sample's buffers, made ahead on a worker, and whether a worker
/// is making them.
static PAIR: Mutex<Option<Pair>> = Mutex::new(None);
static MAKING: AtomicBool = AtomicBool::new(false);
/// The R of the confirming sample, for the turn sample.
static FIRST: Mutex<Option<M3>> = Mutex::new(None);

/// A fresh counter buffer in card memory (zeroed when made, in the common
/// state) and the read-back buffer its counters are copied to.
struct Pair {
    counters: ID3D12Resource,
    read_back: ID3D12Resource,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pair {}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `VICTORY_RR_SURVEY`'s value: the upscaling the first sample is taken at,
/// or None for no survey (`0`). Unset or empty is [`FIRST_AT`].
fn parse_switch(value: Option<&str>) -> Result<Option<u64>, String> {
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        None => Ok(Some(FIRST_AT)),
        Some("0") => Ok(None),
        Some(v) => v.parse::<u64>().map(Some).map_err(|_| format!("VICTORY_RR_SURVEY={v}")),
    }
}

/// The three decodes for a reading's layout: its own first, then the other
/// two the reading knows, so that a refuted reading can name the one that
/// fits.
fn decodes(own: Normals) -> [Normals; 3] {
    match own {
        Normals::Oct24 => [Normals::Oct24, Normals::Xyz, Normals::Octahedral],
        Normals::Octahedral => [Normals::Octahedral, Normals::Oct24, Normals::Xyz],
        Normals::Xyz => [Normals::Xyz, Normals::Oct24, Normals::Octahedral],
    }
}

/// The `VICTORY_RR_NORMALS` value that selects a layout.
fn name(n: Normals) -> &'static str {
    match n {
        Normals::Oct24 => "oct24",
        Normals::Octahedral => "octahedral",
        Normals::Xyz => "xyz",
    }
}

/// The survey's own lines in front of its source: the three decodes in
/// order and the counters' places.
fn layout(order: [Normals; 3]) -> String {
    let decode = |n: Normals| match n {
        Normals::Oct24 => "decode_oct24",
        Normals::Octahedral => "decode_octahedral",
        Normals::Xyz => "decode_xyz",
    };
    let mut out = String::new();
    for (i, n) in order.into_iter().enumerate() {
        out.push_str(&format!("#define DECODE_{i} {}\n", decode(n)));
    }
    for (name, at) in [
        ("W_TILES", W_TILES),
        ("W_SURFACE", W_SURFACE),
        ("W_SKY", W_SKY),
        ("W_FITTED", W_FITTED),
        ("W_GREY", W_GREY),
        ("W_DARK", W_DARK),
        ("W_ALPHA_SET", W_ALPHA_SET),
        ("W_ALPHA_CLEAR", W_ALPHA_CLEAR),
        ("W_ROUGHNESS", W_ROUGHNESS),
        ("W_ALBEDO", W_ALBEDO),
        ("W_FIT", W_FIT),
        ("FIT_WORDS", FIT_WORDS),
    ] {
        out.push_str(&format!("#define {name} {at}u\n"));
    }
    out
}

/// The whole survey pass for a reading: the guide pass's defines for it,
/// the survey's own, the shared view-space surface code, then the entry.
fn source(r: &Reading) -> String {
    format!("{}{}{}{SOURCE}", guides::defines(r), layout(decodes(r.normals)), guides::VIEW_SURFACE)
}

/// The guide pass is built (the `victory-guides` worker, right after it):
/// reads the switch, compiles the survey pass and makes the first sample's
/// buffers, all on that worker.
pub(super) fn prepare(r: &Reading) {
    let first = match parse_switch(std::env::var("VICTORY_RR_SURVEY").ok().as_deref()) {
        Ok(first) => first,
        Err(e) => {
            tracing::warn!("DLSS Ray Reconstruction: G-buffer survey: {e} is not understood; the first sample is taken at upscaling {FIRST_AT}");
            Some(FIRST_AT)
        }
    };
    let Some(first) = first else {
        // trusted: the gate is open from the start and nothing is sampled
        STATE.store(CONFIRMED, Release);
        let _ = PASS.set(None);
        tracing::info!("DLSS Ray Reconstruction: G-buffer survey off (VICTORY_RR_SURVEY=0): the reading is trusted and Ray Reconstruction draws at once");
        return;
    };
    let order = decodes(r.normals);
    let _ = DECODES.set(order);
    match guides::pipeline(&source(r)) {
        Ok(pass) => {
            let _ = PASS.set(Some(pass));
            fill_pair();
            DUE.store(first.max(1), Release);
            tracing::info!(
                "DLSS Ray Reconstruction: G-buffer survey: the pass is built; the first sample is taken at upscaling {} with a G-buffer, and until a sample confirms the reading Super Resolution draws (VICTORY_RR_SURVEY=0 trusts it)",
                first.max(1)
            );
        }
        Err(e) => {
            let _ = PASS.set(None);
            tracing::warn!(error = %e, "DLSS Ray Reconstruction: G-buffer survey: the pass could not be built, so the reading cannot be confirmed and Super Resolution does every upscaling (VICTORY_RR_SURVEY=0 trusts the reading)");
        }
    }
}

/// An upscaling has a G-buffer (where [`super::guides::make`] runs): counts
/// it, and says whether Ray Reconstruction may draw from the reading and
/// whether a sample is due. A few atomic operations, no lock.
pub(super) fn gate() -> (bool, bool) {
    let seen = SEEN.fetch_add(1, Relaxed) + 1;
    let draw = STATE.load(Acquire) == CONFIRMED;
    let sample = seen >= DUE.load(Acquire)
        && !BUSY.load(Acquire)
        && TAKEN.load(Relaxed) < SAMPLES
        && PASS.get().is_some_and(Option::is_some);
    (draw, sample)
}

/// Makes the next sample's buffers here (a worker): a counter buffer of the
/// host's own unordered-access kind (new, zeroed, its memory there) and a
/// read-back buffer, both 1 KB.
fn fill_pair() {
    if MAKING.swap(true, AcqRel) {
        return;
    }
    if lock(&PAIR).is_none() {
        let made = crate::host::host().and_then(|h| Some(Pair { counters: h.uav_buffer(BYTES)?, read_back: h.read_back_buffer(BYTES)? }));
        match made {
            Some(pair) => *lock(&PAIR) = Some(pair),
            None => tracing::warn!("DLSS Ray Reconstruction: G-buffer survey: no buffers for the next sample (tried again when one is due)"),
        }
    }
    MAKING.store(false, Release);
}

/// [`fill_pair`] on a worker, for a thread the title may wait on.
fn make_pair() {
    if MAKING.load(Acquire) {
        return;
    }
    let spawned = std::thread::Builder::new().name("victory-rr-survey-buffers".into()).spawn(fill_pair);
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "DLSS Ray Reconstruction: G-buffer survey: no thread to make its buffers");
    }
}

/// Records a sample into `host`, the title's list, whose descriptor heap is
/// the guide pass's already: the survey pass over `size` with the eight
/// constants of the guide pass (`words`) and its set of the title's targets
/// and the depth (`table`, t0..t4), a barrier, the copy of the counters to
/// the read-back buffer; then a worker waits for them. `albedo` is how the
/// guide pass reads the albedo (through an sRGB view, decoded by the shader),
/// for the line. Whether it recorded (the caller replays the list's state
/// either way, as the heap is ours).
pub(super) fn record(host: &HostList, table: D3D12_GPU_DESCRIPTOR_HANDLE, words: &[u32; 8], size: [u32; 2], albedo: [bool; 2]) -> bool {
    let Some(pass) = PASS.get().and_then(Option::as_ref) else { return false };
    if size.contains(&0) {
        return false;
    }
    if BUSY.swap(true, AcqRel) {
        return false;
    }
    let Some(pair) = lock(&PAIR).take() else {
        // not made yet (or the last try failed): made off this thread, and
        // the sample stays due
        BUSY.store(false, Release);
        make_pair();
        return false;
    };
    let tiles = [size[0].div_ceil(8), size[1].div_ceil(8)];
    let sample = TAKEN.fetch_add(1, Relaxed) + 1;
    let l = &host.list;
    let states = |from, to| [crate::host::transition(&pair.counters, from, to)];
    // SAFETY: an open list; the heap set by the caller holds the table; the
    // root signature declares the eight constants, the table and the root
    // unordered-access view set here; both buffers are held by the list.
    unsafe {
        l.SetComputeRootSignature(&pass.root);
        l.SetPipelineState(&pass.pipeline);
        l.SetComputeRoot32BitConstants(0, words.len() as u32, words.as_ptr().cast(), 0);
        l.SetComputeRootDescriptorTable(1, table);
        // a new buffer is in the common state (and every buffer is again at
        // the end of a submission)
        l.ResourceBarrier(&states(D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_UNORDERED_ACCESS));
        l.SetComputeRootUnorderedAccessView(2, pair.counters.GetGPUVirtualAddress());
        l.Dispatch(tiles[0], tiles[1], 1);
        l.ResourceBarrier(&states(D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE));
        l.CopyBufferRegion(&pair.read_back, 0, &pair.counters, 0, BYTES);
    }
    host.keep(&pair.counters);
    host.keep(&pair.read_back);
    let expected = u64::from(tiles[0]) * u64::from(tiles[1]);
    let read_back = pair.read_back;
    let spawned = std::thread::Builder::new()
        .name("victory-rr-survey".into())
        .spawn(move || collect(read_back, Sample { index: sample, size, expected, albedo }));
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "DLSS Ray Reconstruction: G-buffer survey: no thread to read the sample; the next is taken {AGAIN} upscalings later");
        DUE.store(SEEN.load(Relaxed).saturating_add(AGAIN), Release);
        BUSY.store(false, Release);
    }
    true
}

/// What the worker knows of the sample it waits for.
struct Sample {
    index: u32,
    size: [u32; 2],
    /// Tiles the pass runs over: the count it adds when it is done.
    expected: u64,
    albedo: [bool; 2],
}

/// The 256 counters as they are in `read_back` now: mapped, copied out (1
/// KB), unmapped. None when it cannot be mapped.
fn read(read_back: &ID3D12Resource) -> Option<[u32; WORDS]> {
    let mut at = std::ptr::null_mut();
    let range = D3D12_RANGE { Begin: 0, End: BYTES as usize };
    // SAFETY: a read-back buffer of BYTES bytes; the mapped range is read
    // whole as 256 words (unaligned-safe), and nothing is written to it.
    unsafe {
        read_back.Map(0, Some(&range), Some(&mut at)).ok()?;
        if at.is_null() {
            read_back.Unmap(0, Some(&D3D12_RANGE::default()));
            return None;
        }
        let words = std::ptr::read_unaligned(at.cast::<[u32; WORDS]>());
        read_back.Unmap(0, Some(&D3D12_RANGE::default()));
        Some(words)
    }
}

/// The worker of a sample: waits for its counters (the tile count equal to
/// the expected one on two reads in a row), then logs and decides.
fn collect(read_back: ID3D12Resource, sample: Sample) {
    let until = Instant::now() + WAIT;
    let mut before = None;
    let words = loop {
        std::thread::sleep(POLL);
        let Some(words) = read(&read_back) else { break None };
        let tiles = u64::from(words[W_TILES]);
        if tiles == sample.expected && before == Some(tiles) {
            break Some(words);
        }
        before = Some(tiles);
        if Instant::now() >= until {
            break None;
        }
    };
    drop(read_back);
    match words {
        Some(words) => conclude(&words, &sample),
        None => {
            tracing::info!(
                "DLSS Ray Reconstruction: G-buffer survey sample {}: its counters did not arrive in {} s (the list may not have run, or ran twice); the next is taken {AGAIN} upscalings later",
                sample.index,
                WAIT.as_secs()
            );
            again();
        }
    }
    finish();
}

/// The next sample [`AGAIN`] upscalings from now.
fn again() {
    DUE.store(SEEN.load(Relaxed).saturating_add(AGAIN), Release);
}

/// A sample is over: says so when none is left, frees the gate for the next
/// and makes its buffers.
fn finish() {
    let due = DUE.load(Acquire);
    if due != u64::MAX && TAKEN.load(Relaxed) >= SAMPLES {
        DUE.store(u64::MAX, Release);
        if STATE.load(Acquire) == UNCONFIRMED {
            tracing::warn!(
                "DLSS Ray Reconstruction: G-buffer survey: no sample of {SAMPLES} decided; the reading stays unconfirmed and Super Resolution draws for this run (VICTORY_RR_SURVEY=0 trusts the reading)"
            );
        }
    }
    let more = DUE.load(Acquire) != u64::MAX;
    BUSY.store(false, Release);
    if more {
        fill_pair();
    }
}

type M3 = [[f64; 3]; 3];

/// A fixed-point sum as the pass adds it.
fn fixed(word: u32) -> f64 {
    f64::from(word as i32) / FIXED
}

/// M and C of decode `k` from the counters.
fn sums(words: &[u32; WORDS], k: usize) -> (M3, M3) {
    let at = W_FIT + k * FIT_WORDS;
    let w = |i: usize| fixed(words[at + i]);
    let m = [[w(0), w(1), w(2)], [w(3), w(4), w(5)], [w(6), w(7), w(8)]];
    let (xx, yy, zz, xy, xz, yz) = (w(9), w(10), w(11), w(12), w(13), w(14));
    (m, [[xx, xy, xz], [xy, yy, yz], [xz, yz, zz]])
}

fn det(a: &M3) -> f64 {
    a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1]) - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
        + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0])
}

fn inverse(a: &M3) -> Option<M3> {
    let d = det(a);
    if !(d.is_finite() && d.abs() > 1e-12) {
        return None;
    }
    let c = |r0: usize, c0: usize, r1: usize, c1: usize| a[r0][c0] * a[r1][c1] - a[r0][c1] * a[r1][c0];
    Some([
        [c(1, 1, 2, 2) / d, -c(0, 1, 2, 2) / d, c(0, 1, 1, 2) / d],
        [-c(1, 0, 2, 2) / d, c(0, 0, 2, 2) / d, -c(0, 0, 1, 2) / d],
        [c(1, 0, 2, 1) / d, -c(0, 0, 2, 1) / d, c(0, 0, 1, 1) / d],
    ])
}

fn product(a: &M3, b: &M3) -> M3 {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}

/// The smallest eigenvalue of a symmetric 3x3 (the closed form by angles).
fn least_eigenvalue(a: &M3) -> f64 {
    let p1 = a[0][1] * a[0][1] + a[0][2] * a[0][2] + a[1][2] * a[1][2];
    if p1 == 0.0 {
        return a[0][0].min(a[1][1]).min(a[2][2]);
    }
    let q = (a[0][0] + a[1][1] + a[2][2]) / 3.0;
    let p2 = (a[0][0] - q).powi(2) + (a[1][1] - q).powi(2) + (a[2][2] - q).powi(2) + 2.0 * p1;
    let p = (p2 / 6.0).sqrt();
    let b: M3 = std::array::from_fn(|i| std::array::from_fn(|j| (a[i][j] - if i == j { q } else { 0.0 }) / p));
    let r = (det(&b) / 2.0).clamp(-1.0, 1.0);
    let phi = r.acos() / 3.0;
    q + 2.0 * p * (phi + 2.0 * std::f64::consts::PI / 3.0).cos()
}

/// What a fit says of a decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Says {
    Fits,
    DoesNotFit,
    Undecided,
}

impl Says {
    fn text(self) -> &'static str {
        match self {
            Says::Fits => "fits",
            Says::DoesNotFit => "does not fit",
            Says::Undecided => "undecided",
        }
    }
}

/// The best rotation from a decode's normals to the depth's, and how much of
/// a rotation it is.
#[derive(Clone, Copy, Debug)]
struct Fit {
    r: M3,
    /// Its columns' lengths, and the cosines between columns 0-1, 0-2, 1-2.
    lengths: [f64; 3],
    cosines: [f64; 3],
    det: f64,
    /// The smallest eigenvalue of C over the pixel count ([`SPREAD`]).
    spread: f64,
}

/// R = M * inverse(C) and its measures, for `fitted` pixels. None when C
/// cannot be inverted (no normals, or all in one plane).
fn fit(m: &M3, c: &M3, fitted: u64) -> Option<Fit> {
    let r = product(m, &inverse(c)?);
    let column = |j: usize| [r[0][j], r[1][j], r[2][j]];
    let length = |v: [f64; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    let lengths = [0, 1, 2].map(|j| length(column(j)));
    let cosine = |a: usize, b: usize| {
        let (u, v) = (column(a), column(b));
        let d = u[0] * v[0] + u[1] * v[1] + u[2] * v[2];
        let l = lengths[a] * lengths[b];
        if l > 1e-12 { d / l } else { 0.0 }
    };
    let n = fitted.max(1) as f64;
    let scaled: M3 = c.map(|row| row.map(|v| v / n));
    let all_finite = r.iter().flatten().all(|v| v.is_finite());
    all_finite.then(|| Fit { r, lengths, cosines: [cosine(0, 1), cosine(0, 2), cosine(1, 2)], det: det(&r), spread: least_eigenvalue(&scaled) })
}

/// The bounds on a fit (first values, until a run's numbers for the right
/// and a wrong decode say how wide the margin is): a rotation's columns, shortened a
/// little by noise, at nearly right angles; or columns too short or too
/// close to be any rotation.
fn judge(f: &Fit) -> Says {
    if f.lengths.iter().all(|l| (0.6..=1.15).contains(l)) && f.cosines.iter().all(|c| c.abs() <= 0.25) {
        Says::Fits
    } else if f.lengths.iter().any(|l| *l < 0.3) || f.cosines.iter().any(|c| c.abs() > 0.6) {
        Says::DoesNotFit
    } else {
        Says::Undecided
    }
}

/// What a sample says of a decode: undecided when too little of the picture
/// is surface, too few pixels went into the fit or the normals do not span
/// three directions; otherwise what the fit says.
fn verdict(share: f64, fitted: u64, f: Option<&Fit>) -> Says {
    match f {
        Some(f) if share >= SURFACE_SHARE && fitted >= FITTED_LEAST && f.spread >= SPREAD => judge(f),
        _ => Says::Undecided,
    }
}

/// How far two fits' R are apart (Frobenius).
fn apart(a: &M3, b: &M3) -> f64 {
    a.iter().flatten().zip(b.iter().flatten()).map(|(x, y)| (x - y).powi(2)).sum::<f64>().sqrt()
}

fn show(r: &M3) -> String {
    let row = |r: &[f64; 3]| format!("[{:.2}, {:.2}, {:.2}]", r[0], r[1], r[2]);
    format!("[{}, {}, {}]", row(&r[0]), row(&r[1]), row(&r[2]))
}

/// A sample's counters are in: the line, then the gate.
fn conclude(words: &[u32; WORDS], sample: &Sample) {
    let order = DECODES.get().copied().unwrap_or([Normals::Oct24, Normals::Xyz, Normals::Octahedral]);
    let pixels = (u64::from(sample.size[0]) * u64::from(sample.size[1])).max(1) as f64;
    let (surface, sky, fitted) = (u64::from(words[W_SURFACE]), u64::from(words[W_SKY]), u64::from(words[W_FITTED]));
    let share = surface as f64 / pixels;
    let fits: [Option<Fit>; 3] = std::array::from_fn(|k| {
        let (m, c) = sums(words, k);
        fit(&m, &c, fitted)
    });
    let says: [Says; 3] = std::array::from_fn(|k| verdict(share, fitted, fits[k].as_ref()));
    // one decode's part of the line
    let part = |k: usize| match &fits[k] {
        Some(f) => format!(
            "{}{} {}: lengths [{:.2}, {:.2}, {:.2}], cosines [{:.2}, {:.2}, {:.2}], determinant {}, spread {:.3}",
            name(order[k]),
            if k == 0 { " (the reading's)" } else { "" },
            says[k].text(),
            f.lengths[0],
            f.lengths[1],
            f.lengths[2],
            f.cosines[0],
            f.cosines[1],
            f.cosines[2],
            if f.det >= 0.0 { "+" } else { "-" },
            f.spread
        ),
        None => format!("{}{} undecided: no fit (no normals that span)", name(order[k]), if k == 0 { " (the reading's)" } else { "" }),
    };
    let percent = |n: u64, of: u64| if of == 0 { 0.0 } else { n as f64 * 100.0 / of as f64 };
    let (grey, dark) = (u64::from(words[W_GREY]), u64::from(words[W_DARK]));
    let roughness: Vec<String> = (0..8).map(|i| format!("{:.0}", percent(u64::from(words[W_ROUGHNESS + i]), surface))).collect();
    let mean = |i: usize| if surface == 0 { 0.0 } else { f64::from(words[W_ALBEDO + i]) / 255.0 / surface as f64 };
    let r = fits[0].as_ref().map_or_else(|| "none".to_string(), |f| show(&f.r));
    tracing::info!(
        "DLSS Ray Reconstruction: G-buffer survey sample {}/{SAMPLES}: {}x{}, surface {:.1}% (sky {:.1}%), {fitted} pixels fitted; {}; {}; {}; reflectance grey within a code {:.1}% of the surface, {:.1}% of those at or under code 40; roughness by eighths {}%; albedo mean [{:.3}, {:.3}, {:.3}] (linear; through an sRGB view {}, decoded by the shader {}); target 0 alpha bits ever set {:#04x}, ever clear {:#04x}; R {r}",
        sample.index,
        sample.size[0],
        sample.size[1],
        share * 100.0,
        sky as f64 * 100.0 / pixels,
        part(0),
        part(1),
        part(2),
        percent(grey, surface),
        percent(dark, grey),
        roughness.join("/"),
        mean(0),
        mean(1),
        mean(2),
        sample.albedo[0],
        sample.albedo[1],
        words[W_ALPHA_SET] & 0xff,
        words[W_ALPHA_CLEAR] & 0xff,
    );
    match (STATE.load(Acquire), says[0]) {
        (UNCONFIRMED, Says::Fits) => {
            *lock(&FIRST) = fits[0].map(|f| f.r);
            STATE.store(CONFIRMED, Release);
            DUE.store(SEEN.load(Relaxed).saturating_add(TURN), Release);
            tracing::info!(
                "DLSS Ray Reconstruction: G-buffer survey: the normals layout (VICTORY_RR_NORMALS) is confirmed; Ray Reconstruction draws from here (one more sample {TURN} upscalings later tells whether the normals are in world space)"
            );
        }
        (UNCONFIRMED, Says::DoesNotFit) => {
            STATE.store(REFUTED, Release);
            DUE.store(u64::MAX, Release);
            super::RR_OFF.store(true, Relaxed);
            let other = (1..3).find(|&k| says[k] == Says::Fits).map(|k| order[k]);
            match other {
                Some(n) => tracing::warn!(
                    "DLSS Ray Reconstruction: G-buffer survey: the reading's normals ({}) do not fit the depth's surfaces, {} does (VICTORY_RR_NORMALS={}); Ray Reconstruction is off for this run and Super Resolution draws every upscaling",
                    name(order[0]),
                    name(n),
                    name(n)
                ),
                None => tracing::warn!(
                    "DLSS Ray Reconstruction: G-buffer survey: the reading's normals ({}) do not fit the depth's surfaces, and neither do {} nor {}; Ray Reconstruction is off for this run and Super Resolution draws every upscaling",
                    name(order[0]),
                    name(order[1]),
                    name(order[2])
                ),
            }
        }
        (UNCONFIRMED, Says::Undecided) => {
            again();
            tracing::info!(
                "DLSS Ray Reconstruction: G-buffer survey: undecided; Super Resolution draws on, and the next sample is taken {AGAIN} upscalings later"
            );
        }
        (CONFIRMED, Says::Fits) => {
            DUE.store(u64::MAX, Release);
            let first = *lock(&FIRST);
            match (first, fits[0]) {
                (Some(a), Some(b)) => {
                    let d = apart(&a, &b.r);
                    if d > TURNED {
                        tracing::info!(
                            "DLSS Ray Reconstruction: G-buffer survey: the fit turned by {d:.2} since the confirmation: the normals are stored in world space (the camera turned them); Ray Reconstruction draws on"
                        );
                    } else {
                        tracing::info!(
                            "DLSS Ray Reconstruction: G-buffer survey: the fit moved by {d:.2} since the confirmation: the normals are in view space, or the camera did not turn; Ray Reconstruction draws on"
                        );
                    }
                }
                _ => tracing::info!("DLSS Ray Reconstruction: G-buffer survey: the turn sample fits; Ray Reconstruction draws on"),
            }
        }
        (CONFIRMED, says) => {
            // the gate stays open: one scene the fit does not hold in is not
            // the reading's fault; the line above has its numbers
            again();
            tracing::info!(
                "DLSS Ray Reconstruction: G-buffer survey: the turn sample is {}; Ray Reconstruction draws on, and the turn sample is taken again {AGAIN} upscalings later",
                says.text()
            );
        }
        _ => {}
    }
}

/// The survey pass, after the guide pass's defines for the reading, the
/// survey's own ([`layout`]) and [`guides::VIEW_SURFACE`]. Its root
/// signature takes the guide pass's eight constants and the first five of
/// its descriptors (the title's four targets and the depth), and the counters
/// as a root unordered-access view.
///
/// One thread a tile of 8x8 pixels sums its pixels in registers and adds
/// each counter once (an atomic add, a few dozen a tile). A surface pixel's
/// depth normal is the cross product of its neighbours' differences across
/// it; one at the picture's edge, beside the sky or at a depth step (the two
/// differences on an axis far apart: an edge or a crease) is left out of the
/// fits, so a silhouette does not stand for a surface.
const SOURCE: &str = r#"
#define RS_SURVEY "RootConstants(num32BitConstants=8, b0), DescriptorTable(SRV(t0, numDescriptors=5)), UAV(u0)"
cbuffer Set : register(b0) {
    uint width; uint height; float ray_x; float ray_y; uint inverted; uint decode_srgb; float depth_a; float depth_b;
};
Texture2D<float4> target0 : register(t0);
Texture2D<float4> target1 : register(t1);
Texture2D<float4> target2 : register(t2);
Texture2D<float4> target3 : register(t3);
Texture2D<float> depth : register(t4);
RWStructuredBuffer<uint> sums : register(u0);

// the three layouts a normals target may hold, each to a unit vector
float3 survey_unit(float3 n) { return dot(n, n) > 1e-6 ? normalize(n) : float3(0, 0, 1); }
float3 survey_fold(float2 f) {
    float3 n = float3(f, 1.0 - abs(f.x) - abs(f.y));
    float w = saturate(-n.z);
    n.xy += (n.xy >= 0.0) ? -w : w;
    return survey_unit(n);
}
float3 decode_oct24(float4 t) {
    uint3 bytes = min(uint3(t.gba * 255.0 + 0.5), 255u);
    uint word = bytes.x | (bytes.y << 8) | (bytes.z << 16);
    return survey_fold(float2(word & 4095u, word >> 12) / 2047.5 - 1.0);
}
float3 decode_octahedral(float4 t) { return survey_fold(t.xy * 2.0 - 1.0); }
float3 decode_xyz(float4 t) { return survey_unit(t.xyz * 2.0 - 1.0); }
// the albedo as the guide pass reads it
float3 survey_albedo(float4 t) {
    if (decode_srgb == 0) return t.rgb;
    float3 lo = t.rgb / 12.92;
    float3 hi = pow(max((t.rgb + 0.055) / 1.055, 0.0), 2.4);
    return lerp(lo, hi, step(0.04045, t.rgb));
}

// the depth's surface normal at q in view space, facing the eye; false at
// the picture's edge, where a neighbour is sky, and at a depth step
bool surface_normal(int2 q, out float3 g) {
    g = float3(0, 0, 0);
    if (q.x <= 0 || q.y <= 0 || q.x >= int(width) - 1 || q.y >= int(height) - 1) return false;
    float2 size = float2(width, height);
    float2 rays = float2(ray_x, ray_y);
    float3 c, l, r, u, w;
    if (!view_point(depth, q, size, rays, depth_a, depth_b, inverted, c)) return false;
    if (!view_point(depth, q + int2(-1, 0), size, rays, depth_a, depth_b, inverted, l)) return false;
    if (!view_point(depth, q + int2(1, 0), size, rays, depth_a, depth_b, inverted, r)) return false;
    if (!view_point(depth, q + int2(0, -1), size, rays, depth_a, depth_b, inverted, u)) return false;
    if (!view_point(depth, q + int2(0, 1), size, rays, depth_a, depth_b, inverted, w)) return false;
    // on a surface the step before the pixel and the one after it match
    float3 x0 = c - l, x1 = r - c, y0 = c - u, y1 = w - c;
    if (length(x0 - x1) > 0.25 * max(length(x0), length(x1))) return false;
    if (length(y0 - y1) > 0.25 * max(length(y0), length(y1))) return false;
    // the same turn of the cross product as view_nov's
    float3 n = cross(w - u, r - l);
    float len2 = dot(n, n);
    if (!(len2 > 1e-30) || !all(isfinite(n))) return false;
    n *= rsqrt(len2);
    g = dot(n, -c) < 0.0 ? -n : n;
    return true;
}

// one decode's sums: M = g d^T row by row, C's diagonal and its xy, xz, yz
void accumulate(float3 g, float3 d, inout float3x3 m, inout float3 diag, inout float3 off) {
    m += float3x3(g.x * d, g.y * d, g.z * d);
    diag += d * d;
    off += float3(d.x * d.y, d.x * d.z, d.y * d.z);
}
// a sum in fixed point (times 64, two's complement), added once
void add_fixed(uint at, float v) {
    int f = int(round(v * 64.0));
    if (f != 0) InterlockedAdd(sums[at], asuint(f));
}
void add_count(uint at, uint v) {
    if (v != 0) InterlockedAdd(sums[at], v);
}
void add_fit(uint at, float3x3 m, float3 diag, float3 off) {
    [unroll] for (uint i = 0; i < 3; i++) {
        [unroll] for (uint j = 0; j < 3; j++) add_fixed(at + i * 3 + j, m[i][j]);
    }
    add_fixed(at + 9, diag.x);
    add_fixed(at + 10, diag.y);
    add_fixed(at + 11, diag.z);
    add_fixed(at + 12, off.x);
    add_fixed(at + 13, off.y);
    add_fixed(at + 14, off.z);
}

[RootSignature(RS_SURVEY)]
[numthreads(1, 1, 1)]
void main(uint3 tile : SV_DispatchThreadID) {
    uint2 origin = tile.xy * 8;
    uint surface = 0, sky = 0, fitted = 0, grey = 0, dark = 0, alpha_set = 0, alpha_clear = 0;
    uint hist[8] = { 0, 0, 0, 0, 0, 0, 0, 0 };
    float3 albedo = float3(0, 0, 0);
    float3x3 m0 = (float3x3)0, m1 = (float3x3)0, m2 = (float3x3)0;
    float3 diag0 = 0, diag1 = 0, diag2 = 0, off0 = 0, off1 = 0, off2 = 0;
    for (uint i = 0; i < 64; i++) {
        uint2 q = origin + uint2(i % 8, i / 8);
        if (q.x >= width || q.y >= height) continue;
        int3 p = int3(q, 0);
        float z = depth.Load(p);
        // the sky: the depth's far end, as the guide pass tells it
        bool empty = inverted != 0 ? z <= 0.0 : z >= 1.0;
        if (empty) { sky++; continue; }
        surface++;
        uint a = min(uint(target0.Load(p).a * 255.0 + 0.5), 255u);
        alpha_set |= a;
        alpha_clear |= ~a & 255u;
        float rough = saturate(ROUGHNESS(p));
        hist[min(uint(rough * 8.0), 7u)]++;
        albedo += saturate(survey_albedo(ALBEDO_TARGET.Load(p)));
#ifdef F0_TARGET
        // grey reflectance (r, g, b within a code), and how much of it is a
        // dielectric's (code 36 is 4%)
        uint3 e = min(uint3(F0_TARGET.Load(p).rgb * 255.0 + 0.5), 255u);
        uint hi = max(e.r, max(e.g, e.b));
        uint lo = min(e.r, min(e.g, e.b));
        if (hi - lo <= 1u) { grey++; if (hi <= 40u) dark++; }
#endif
        float3 g;
        if (!surface_normal(int2(q), g)) continue;
        fitted++;
        float4 t = NORMAL_TARGET.Load(p);
        accumulate(g, DECODE_0(t), m0, diag0, off0);
        accumulate(g, DECODE_1(t), m1, diag1, off1);
        accumulate(g, DECODE_2(t), m2, diag2, off2);
    }
    add_count(W_SURFACE, surface);
    add_count(W_SKY, sky);
    add_count(W_FITTED, fitted);
    add_count(W_GREY, grey);
    add_count(W_DARK, dark);
    if (alpha_set != 0) InterlockedOr(sums[W_ALPHA_SET], alpha_set);
    if (alpha_clear != 0) InterlockedOr(sums[W_ALPHA_CLEAR], alpha_clear);
    [unroll] for (uint b = 0; b < 8; b++) add_count(W_ROUGHNESS + b, hist[b]);
    add_count(W_ALBEDO, uint(round(albedo.r * 255.0)));
    add_count(W_ALBEDO + 1, uint(round(albedo.g * 255.0)));
    add_count(W_ALBEDO + 2, uint(round(albedo.b * 255.0)));
    if (fitted != 0) {
        add_fit(W_FIT, m0, diag0, off0);
        add_fit(W_FIT + FIT_WORDS, m1, diag1, off1);
        add_fit(W_FIT + 2 * FIT_WORDS, m2, diag2, off2);
    }
    // last: the worker takes the sample once every tile has counted itself
    InterlockedAdd(sums[W_TILES], 1u);
}
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::s;

    /// A small generator of numbers, the same every run.
    struct Noise(u64);
    impl Noise {
        fn next(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
        }
        fn unit(&mut self) -> [f64; 3] {
            loop {
                let v = [self.next(), self.next(), self.next()];
                let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
                if l > 0.1 && l <= 1.0 {
                    return v.map(|c| c / l);
                }
            }
        }
    }

    fn normalized(v: [f64; 3]) -> [f64; 3] {
        let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        v.map(|c| c / l)
    }

    /// The counters a pass would leave for `pairs` of (depth normal, decoded
    /// normal) as the decode at slot 0, in its fixed point.
    fn counters(pairs: &[([f64; 3], [f64; 3])]) -> [u32; WORDS] {
        let mut m = [[0.0; 3]; 3];
        let mut c = [0.0; 6];
        for (g, d) in pairs {
            for i in 0..3 {
                for j in 0..3 {
                    m[i][j] += g[i] * d[j];
                }
            }
            c[0] += d[0] * d[0];
            c[1] += d[1] * d[1];
            c[2] += d[2] * d[2];
            c[3] += d[0] * d[1];
            c[4] += d[0] * d[2];
            c[5] += d[1] * d[2];
        }
        let to = |v: f64| (v * FIXED).round() as i32 as u32;
        let mut words = [0u32; WORDS];
        for i in 0..3 {
            for j in 0..3 {
                words[W_FIT + i * 3 + j] = to(m[i][j]);
            }
        }
        for (k, v) in c.into_iter().enumerate() {
            words[W_FIT + 9 + k] = to(v);
        }
        words[W_FITTED] = pairs.len() as u32;
        words
    }

    fn fit_of(pairs: &[([f64; 3], [f64; 3])]) -> Option<Fit> {
        let words = counters(pairs);
        let (m, c) = sums(&words, 0);
        fit(&m, &c, u64::from(words[W_FITTED]))
    }

    /// A rotation: about z by 0.7, then about x by -0.4 (a camera looking
    /// down a little).
    fn camera() -> M3 {
        let (a, b) = (0.7f64, -0.4f64);
        let z = [[a.cos(), -a.sin(), 0.0], [a.sin(), a.cos(), 0.0], [0.0, 0.0, 1.0]];
        let x = [[1.0, 0.0, 0.0], [0.0, b.cos(), -b.sin()], [0.0, b.sin(), b.cos()]];
        product(&x, &z)
    }

    fn apply(r: &M3, v: [f64; 3]) -> [f64; 3] {
        std::array::from_fn(|i| (0..3).map(|k| r[i][k] * v[k]).sum())
    }

    #[test]
    fn the_fixed_point_comes_back() {
        assert_eq!(fixed(64), 1.0);
        assert_eq!(fixed((-64i32) as u32), -1.0);
        assert_eq!(fixed((-5i32) as u32), -5.0 / 64.0);
        assert_eq!(fixed(0), 0.0);
        // a large negative sum, as many tiles add it
        assert_eq!(fixed((-3_000_000i32 * 64) as u32), -3_000_000.0);
    }

    #[test]
    fn a_rotation_with_noise_fits() {
        let mut noise = Noise(0x9e37_79b9_7f4a_7c15);
        let v = camera();
        let pairs: Vec<_> = (0..20_000)
            .map(|_| {
                let d = noise.unit();
                // the depth's normal is the rotated one, noisy; the decoded
                // one is a little off its surface too (a normal map)
                let g = apply(&v, d);
                let g = normalized([g[0] + 0.3 * noise.next(), g[1] + 0.3 * noise.next(), g[2] + 0.3 * noise.next()]);
                let d = normalized([d[0] + 0.15 * noise.next(), d[1] + 0.15 * noise.next(), d[2] + 0.15 * noise.next()]);
                (g, d)
            })
            .collect();
        let f = fit_of(&pairs).expect("a fit");
        assert_eq!(judge(&f), Says::Fits, "{f:?}");
        assert_eq!(verdict(0.6, pairs.len() as u64, Some(&f)), Says::Fits);
        assert!(f.det > 0.0);
        // and it is near the rotation that made it
        assert!(apart(&f.r, &v) < 0.2, "{f:?}");
        // the same normals stored mirrored (a left-handed store) fit too,
        // with the determinant's sign the other way
        let mirrored: Vec<_> = pairs.iter().map(|(g, d)| (*g, [d[0], d[1], -d[2]])).collect();
        let f = fit_of(&mirrored).expect("a fit");
        assert_eq!(judge(&f), Says::Fits, "{f:?}");
        assert!(f.det < 0.0);
    }

    #[test]
    fn normals_that_have_nothing_to_do_with_the_depth_do_not_fit() {
        let mut noise = Noise(0x2545_f491_4f6c_dd1d);
        let pairs: Vec<_> = (0..20_000).map(|_| (noise.unit(), noise.unit())).collect();
        let f = fit_of(&pairs).expect("a fit");
        assert_eq!(judge(&f), Says::DoesNotFit, "{f:?}");
        assert_eq!(verdict(0.6, pairs.len() as u64, Some(&f)), Says::DoesNotFit);
    }

    #[test]
    fn normals_all_one_way_decide_nothing() {
        let mut noise = Noise(0x1234_5678_9abc_def1);
        let v = camera();
        // a floor, seen from above: every decoded normal is up
        let pairs: Vec<_> = (0..20_000)
            .map(|_| {
                let d = normalized([0.01 * noise.next(), 0.01 * noise.next(), 1.0]);
                (apply(&v, d), d)
            })
            .collect();
        let f = fit_of(&pairs);
        assert_eq!(verdict(0.6, pairs.len() as u64, f.as_ref()), Says::Undecided, "{f:?}");
        // no normals at all: no fit
        assert!(fit_of(&[]).is_none());
        assert_eq!(verdict(0.6, 0, None), Says::Undecided);
    }

    #[test]
    fn too_little_surface_decides_nothing() {
        let mut noise = Noise(0x0bad_cafe_dead_beef);
        let v = camera();
        let pairs: Vec<_> = (0..20_000)
            .map(|_| {
                let d = noise.unit();
                (apply(&v, d), d)
            })
            .collect();
        let f = fit_of(&pairs).expect("a fit");
        assert_eq!(verdict(0.6, pairs.len() as u64, Some(&f)), Says::Fits);
        assert_eq!(verdict(0.1, pairs.len() as u64, Some(&f)), Says::Undecided);
        assert_eq!(verdict(0.6, 100, Some(&f)), Says::Undecided);
    }

    #[test]
    fn a_turned_camera_turns_the_fit() {
        let mut noise = Noise(0x5151_5151_5151_5151);
        let v = camera();
        let turn = |a: f64| [[a.cos(), -a.sin(), 0.0], [a.sin(), a.cos(), 0.0], [0.0, 0.0, 1.0]];
        let sample = |r: &M3, noise: &mut Noise| {
            let pairs: Vec<_> = (0..5_000)
                .map(|_| {
                    let d = noise.unit();
                    (apply(r, d), d)
                })
                .collect();
            fit_of(&pairs).expect("a fit").r
        };
        let first = sample(&v, &mut noise);
        let same = sample(&v, &mut noise);
        let turned = sample(&product(&v, &turn(0.5)), &mut noise);
        assert!(apart(&first, &same) < TURNED);
        assert!(apart(&first, &turned) > TURNED);
    }

    #[test]
    fn the_least_eigenvalue() {
        assert!((least_eigenvalue(&[[3.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 2.0]]) - 1.0).abs() < 1e-12);
        // eigenvalues 1 and 3 of [[2,1],[1,2]], and 5
        let e = least_eigenvalue(&[[2.0, 1.0, 0.0], [1.0, 2.0, 0.0], [0.0, 0.0, 5.0]]);
        assert!((e - 1.0).abs() < 1e-9, "{e}");
    }

    #[test]
    fn the_switch() {
        assert_eq!(parse_switch(None), Ok(Some(FIRST_AT)));
        assert_eq!(parse_switch(Some(" ")), Ok(Some(FIRST_AT)));
        assert_eq!(parse_switch(Some("0")), Ok(None));
        assert_eq!(parse_switch(Some("240")), Ok(Some(240)));
        assert!(parse_switch(Some("soon")).is_err());
    }

    #[test]
    fn the_reading_is_first_of_the_decodes() {
        for own in [Normals::Oct24, Normals::Octahedral, Normals::Xyz] {
            let order = decodes(own);
            assert_eq!(order[0], own);
            // all three layouts, once each
            for n in [Normals::Oct24, Normals::Octahedral, Normals::Xyz] {
                assert_eq!(order.iter().filter(|o| **o == n).count(), 1);
            }
        }
    }

    #[test]
    fn the_counters_fit_in_their_words() {
        assert!(W_ROUGHNESS + 8 <= W_ALBEDO);
        assert!(W_ALBEDO + 3 <= W_FIT);
        assert!(W_FIT + 3 * FIT_WORDS <= WORDS);
        assert!(15 <= FIT_WORDS);
    }

    #[test]
    fn the_survey_compiles() {
        // the shader compiler needs no device
        for r in guides::test_readings() {
            let code = crate::host::compile(&source(&r), s!("main"), s!("cs_5_1"));
            assert!(code.as_ref().is_ok_and(|c| !c.is_empty()), "{r:?}: {:?}", code.err());
        }
    }
}
