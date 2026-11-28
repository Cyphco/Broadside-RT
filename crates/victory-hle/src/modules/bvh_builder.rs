//! `XboxBvhBuilder.dll`: the console's ray-tracing structure builder, as the
//! title calls it. Not the 52 compute programs it records (those the layer
//! sees as dispatches, `victory_gpu::pipeline`), but the class in front of
//! them: one object the title makes at start, and seven of its functions,
//! which take Direct3D's own descriptions of what to build (geometry and
//! instances by address, where the structure goes, where its scratch memory
//! is, where a size is to be stored afterwards).
//!
//! With `VICTORY_RT_NATIVE=1` the title's imports of those seven are bound to
//! the functions here ([`Interpose`]), which call the title's own DLL and
//! keep count: how many structures the title asks to be built, unpacked and
//! copied, and how long the DLL takes to record that on the title's thread.
//! Before a call is recorded, what the GPU side cannot know from the
//! dispatches is handed on: the length of every structure and scratch
//! memory (the builder's own size calculation), the slot each build stores
//! its compacted size at, and from it the length of a compacted copy (a
//! clone's is its source's). The structures themselves are still built by
//! the title's own programs, translated: the same switch lets them run (as
//! `VICTORY_BVH_BUILDER=1` does, `victory_gpu::pipeline`), so they are built
//! on the card, in the layer's copies of title memory, and nothing of them is
//! staged in between. Without the switch the imports are bound as before and
//! none of this is reached.
//!
//! The size written early (`VICTORY_BVH_SIZE_EARLY=1`, the prebuild size
//! stored into the slot at the build call) stays off. Tried in the baseline
//! runs of the current tree (victory-nvidia-play-20261128-020646-26992 without
//! it, -021116-39408 with it, same start and save), it did not do what it is
//! for: 1,065 of 1,763 copies (60 %) found it still in the slot, against the
//! 95 % it needs, and the accesses lost below 4 GiB (an offset on a base that
//! read 0) went from 12.0 a frame to 35.3 instead of falling; the card's
//! tracing time rose with them, 11.3 to 20.6 ms a frame. The library's call
//! never changed a size written early (0 in that run), so what takes it out
//! of the slot before the copy is not known yet. Both runs were short (65
//! and 75 s in the world).
//!
//! `VICTORY_RT_TRACE=1` (with the switch) also logs the first calls of each
//! kind with the descriptions they were given, as dwords: the batched build's
//! description is the console's own and its layout is not public, so it is
//! read off a run before anything here relies on it.
//!
//! This is the place where the title says what it wants in terms the host
//! understands. A dispatch of the builder names its memory in a spilled table
//! of addresses and constants (`victory_shader::spill`); a call here names a
//! destination, a source and a size.
// The exported names are the title's.
#![allow(non_snake_case)]
// Title code calls these through its import table.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use victory_loader::{ImportResolver, Provenance, Resolution};
use victory_pe::ImportSymbol;

/// The DLL the title imports the builder from (it ships beside the
/// executable and is mapped like it).
pub const BUILDER_DLL: &str = "XboxBvhBuilder.dll";

// The seven functions, by their place in [`NAMES`].
const CONSTRUCT: usize = 0;
const DESTROY: usize = 1;
const BUILD: usize = 2;
const COPY: usize = 3;
const PREBUILD: usize = 4;
const REHYDRATE: usize = 5;
const MORTON: usize = 6;

/// What the title imports, as its import table spells them (retail build
/// 1.0.2.1; the DLL exports five more that the title does not use).
const NAMES: [&str; 7] = [
    "??0XboxBvhBuilder@@QEAA@PEAUID3D12Device11@@_N@Z",
    "??1XboxBvhBuilder@@QEAA@XZ",
    "?BuildRaytracingAccelerationStructureBatched2X@XboxBvhBuilder@@QEAAXPEAUID3D12GraphicsCommandList6@@IPEBUD3D12XBOX_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_BATCHED_DESC2@@@Z",
    "?CopyRaytracingAccelerationStructure@XboxBvhBuilder@@QEAAXPEAUID3D12GraphicsCommandList4@@_K1W4D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE@@@Z",
    "?GetRaytracingAccelerationStructurePrebuildInfo@XboxBvhBuilder@@QEAAXPEBUD3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS@@PEBUD3D12XBOX_XDXR_STREAM_DESC@@PEAUD3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO@@@Z",
    "?RehydrateRaytracingAccelerationStructureBatched2X@XboxBvhBuilder@@QEAAJPEAUID3D12GraphicsCommandList8@@IPEBUD3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC@@PEB_K@Z",
    "?Set64BitMortonCodes@XboxBvhBuilder@@QEAAX_N@Z",
];

/// Short names for the log, in the same order.
const KINDS: [&str; 7] = ["construct", "destroy", "build", "copy", "prebuild", "rehydrate", "morton"];

/// The title's own functions, by [`NAMES`].
static ORIGINALS: [AtomicUsize; 7] = [const { AtomicUsize::new(0) }; 7];

// Member functions of a class: the object first, then the arguments, in the
// host's one calling convention.
type Construct = unsafe extern "system" fn(*mut c_void, *mut c_void, u8) -> *mut c_void;
type Destroy = unsafe extern "system" fn(*mut c_void);
type Build = unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *const c_void);
type Copy = unsafe extern "system" fn(*mut c_void, *mut c_void, u64, u64, i32);
type Prebuild = unsafe extern "system" fn(*mut c_void, *const Inputs, *const c_void, *mut PrebuildInfo);
type Rehydrate = unsafe extern "system" fn(*mut c_void, *mut c_void, u32, *const BuildDesc, *const u64) -> i32;
type Morton = unsafe extern "system" fn(*mut c_void, u8);

/// What is to be built, as Direct3D 12 describes it on every platform
/// (`D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS`): top or bottom
/// level, build flags, how many instances or geometries, how they are laid
/// out, and where they are (instances: a title address; geometries: an array
/// of descriptions, or of pointers to them).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct Inputs {
    kind: u32,
    flags: u32,
    count: u32,
    layout: u32,
    descs: u64,
}

/// One build or one unpacking (`D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC`):
/// where the structure goes, what it is made of, the structure it updates or
/// is unpacked from, and its scratch memory. All title addresses.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct BuildDesc {
    dest: u64,
    inputs: Inputs,
    source: u64,
    scratch: u64,
}

/// What a build needs at most (`D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO`):
/// bytes of the result, of scratch memory, and of scratch memory for an update.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct PrebuildInfo {
    result: u64,
    scratch: u64,
    update_scratch: u64,
}

/// One build of a batch (`D3D12XBOX_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_BATCHED_DESC2`,
/// not public). Read off traced calls: every batch seen was an array of
/// 80-byte entries, each a [`BuildDesc`] followed by the facts the title
/// wants back about the structure once it is built.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct BatchedDesc {
    build: BuildDesc,
    /// How many [`PostbuildDesc`] `postbuild` points at (1 in every call
    /// seen, of builds that allow compaction).
    postbuild_count: u32,
    /// Zero in every call seen (padding before the pointer).
    unused: u32,
    /// Memory of the title's (its stack, in the calls seen).
    postbuild: u64,
    /// Zero in every call seen.
    rest: [u64; 2],
}

/// A fact asked for about a built structure
/// (`D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC`): the
/// title address the builder's programs store it at, and which fact (0:
/// the size the structure compacts to). The title reads that address a
/// frame or two later and allocates the compacted copy by it.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct PostbuildDesc {
    dest: u64,
    kind: u32,
    unused: u32,
}

const _: () = assert!(size_of::<Inputs>() == 24);
const _: () = assert!(size_of::<BuildDesc>() == 48);
const _: () = assert!(size_of::<BatchedDesc>() == 80);
const _: () = assert!(size_of::<PostbuildDesc>() == 16);
const _: () = assert!(size_of::<PrebuildInfo>() == 24);

// Direct3D 12's public values for what a build's inputs say.
const TOP_LEVEL: u32 = 0;
const BOTTOM_LEVEL: u32 = 1;
const LAYOUT_ARRAY: u32 = 0;
const LAYOUT_POINTERS: u32 = 1;
/// The build flag that asks for an update of an existing structure.
const PERFORM_UPDATE: u32 = 0x20;
// Direct3D 12's copy modes that say how long a copy is: a clone is as long
// as its source, a compaction as long as the size its build stored.
const COPY_CLONE: i32 = 0;
const COPY_COMPACT: i32 = 1;
/// Geometry descriptions read per build at most (1 to 33 were seen).
const GEOMETRIES_MOST: u32 = 256;
/// Kinds of description counted and said, at most.
const FORMATS_MOST: usize = 16;
/// The key of a description that does not read as Direct3D's.
const UNREAD_KEY: u32 = 0xFF00_0000;

// What a stamped call recorded, by place in the card's sums.
const STAMP_BOTTOM: usize = 0;
const STAMP_TOP: usize = 1;
const STAMP_UPDATE: usize = 2;
const STAMP_MIXED: usize = 3;
const STAMP_COMPACT: usize = 4;
const STAMP_COPY: usize = 5;
const STAMP_REHYDRATE: usize = 6;
// (The eighth is not a call of the builder: the dispatches that walk the
// structures, which the GPU side stamps where it records them.)
const STAMP_NAMES: [&str; 8] = ["bottom", "top", "update", "mixed", "compact", "copy", "rehydrate", "trace"];
const _: () = assert!(STAMP_NAMES.len() <= victory_gpu::CALL_STAMP_KINDS);
const _: () = assert!(STAMP_NAMES.len() - 1 == victory_gpu::CALL_STAMP_TRACE);

/// One geometry of a bottom level (`D3D12_RAYTRACING_GEOMETRY_DESC`) as
/// Direct3D 12 lays it out on the PC: type (0 triangles, 1 procedural boxes)
/// and flags (1 opaque, 2 any-hit once), then the triangles' description. For
/// boxes the same bytes hold the box count where `transform` is, and the boxes'
/// address where `index_format` and `vertex_format` are. A guess: whether the
/// console's library is handed this layout is what `plausible` and the stats
/// line check in a run.
///
/// The formats `plausible` takes are read off traced calls (20 runs, 766
/// traced builds): every geometry of those named index format 53 (16-bit
/// indices, typeless, in Direct3D's numbering), with vertex format 6 and a
/// stride of 12 or vertex format 16 and a stride of 8. That is the first
/// builds of each run only, so it stays a guess until the stats line of a
/// run shows `unread` at zero.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct GeometryDesc {
    kind: u32,
    flags: u32,
    transform: u64,
    index_format: u32,
    vertex_format: u32,
    index_count: u32,
    vertex_count: u32,
    indices: u64,
    vertices: u64,
    vertex_stride: u64,
}

const _: () = assert!(size_of::<GeometryDesc>() == 56);

impl GeometryDesc {
    /// Whether the fields read as Direct3D's (formats it knows, counts that
    /// are possible): a description of the console's own layout fails this.
    fn plausible(&self) -> bool {
        match self.kind {
            0 => {
                let indexed = self.index_format != 0;
                // (Index formats: none, 32 bits, 16 bits typeless, which is
                // what the title names, and 16 bits unsigned.)
                self.flags <= 3
                    && matches!(self.index_format, 0 | 42 | 53 | 57)
                    && matches!(self.vertex_format, 6 | 10 | 11 | 13 | 16 | 24 | 28 | 31 | 34 | 35 | 37 | 49 | 51)
                    && self.vertices != 0
                    && (4..=256).contains(&self.vertex_stride)
                    && (1..=1 << 26).contains(&self.vertex_count)
                    && (!indexed || (self.indices != 0 && (3..=1 << 26).contains(&self.index_count) && self.index_count % 3 == 0))
            }
            // (The box address is the qword where the two formats are.)
            1 => {
                let boxes = u64::from(self.index_format) | u64::from(self.vertex_format) << 32;
                self.flags <= 3 && (1..=1 << 26).contains(&self.transform) && boxes != 0
            }
            _ => false,
        }
    }

    /// Triangles, if it reads as a triangle geometry; else 0.
    fn triangles(&self) -> u64 {
        if self.kind != 0 || !self.plausible() {
            return 0;
        }
        u64::from(if self.index_format != 0 { self.index_count } else { self.vertex_count } / 3)
    }

    /// Procedural boxes, if it reads as a box geometry; else 0.
    fn boxes(&self) -> u64 {
        if self.kind == 1 && self.plausible() { self.transform } else { 0 }
    }

    /// What kind of description it is, for counting: the formats it names.
    fn key(&self) -> u32 {
        if !self.plausible() {
            UNREAD_KEY
        } else if self.kind == 1 {
            1 << 24
        } else {
            self.vertex_format << 8 | self.index_format & 0xFF
        }
    }
}

/// Geometry `n` of a bottom level's `inputs`, read where the title's library
/// has just read it for the sizes. None for a top level, a count or layout
/// that is not one, or an address that cannot be the title's.
fn geometry(inputs: &Inputs, n: u32) -> Option<GeometryDesc> {
    let title = 1u64 << 16..1u64 << 47;
    if inputs.kind != BOTTOM_LEVEL || n >= inputs.count.min(GEOMETRIES_MOST) || !title.contains(&inputs.descs) {
        return None;
    }
    // every read is through the kernel, bounded by the 56 bytes of one description: whether the
    // console's layout is the one described is what this step checks, so an entry that is not a
    // pointer, or a description that is shorter, must fail here and not fault the recording thread.
    let at = match inputs.layout {
        LAYOUT_ARRAY => inputs.descs + size_of::<GeometryDesc>() as u64 * u64::from(n),
        LAYOUT_POINTERS => {
            let mut entry = [0u8; 8];
            if !victory_gpu::read_title_memory(inputs.descs + 8 * u64::from(n), &mut entry) {
                return None;
            }
            u64::from_le_bytes(entry)
        }
        _ => return None,
    };
    if !title.contains(&at) {
        return None;
    }
    let mut bytes = [0u8; size_of::<GeometryDesc>()];
    if !victory_gpu::read_title_memory(at, &mut bytes) {
        return None;
    }
    // SAFETY: `bytes` is a whole description of 56 bytes, and the fields are plain integers.
    Some(unsafe { bytes.as_ptr().cast::<GeometryDesc>().read_unaligned() })
}

/// What a batch was made of, as far as the call's own descriptions say.
#[derive(Default)]
struct Seen {
    bottom: u32,
    top: u32,
    updates: u32,
    /// The first size slot written early (`VICTORY_BVH_SIZE_EARLY`) and the
    /// size put there, to be looked at once the title's call is through.
    early: Option<(u64, u64)>,
}

impl Seen {
    /// What the card's time for this batch is filed under.
    fn stamp(&self) -> usize {
        if self.updates > 0 && self.updates == self.bottom + self.top {
            STAMP_UPDATE
        } else if self.updates == 0 && self.top == 0 && self.bottom > 0 {
            STAMP_BOTTOM
        } else if self.updates == 0 && self.bottom == 0 && self.top > 0 {
            STAMP_TOP
        } else {
            STAMP_MIXED
        }
    }
}

/// Since the last line: what the builds were made of, what became of the
/// sizes written early, and the copies by mode. The builds by level, the
/// updates, the instances and the copies are counted in every run with
/// `VICTORY_RT_NATIVE=1` (they come from what the call was handed and is read
/// anyway) and said by the standing line; the rest only with
/// `VICTORY_BVH_STATS` or `VICTORY_BVH_SIZE_EARLY`.
struct Made {
    bottom: AtomicU64,
    top: AtomicU64,
    updates: AtomicU64,
    geometries: AtomicU64,
    triangles: AtomicU64,
    boxes: AtomicU64,
    instances: AtomicU64,
    /// Result bytes and triangles of the bottom levels whose every geometry
    /// read as triangles: what the console's size is per triangle.
    prebuilt: AtomicU64,
    prebuilt_triangles: AtomicU64,
    /// By copy mode 0 to 4 (clone, compact, decode, serialise, deserialise),
    /// then any other.
    copies: [AtomicU64; 6],
    early: AtomicU64,
    early_refused: AtomicU64,
    early_undone: AtomicU64,
    /// Copies whose slot still held the early size, and those whose did not.
    early_copies: [AtomicU64; 2],
}

static MADE: Made = Made {
    bottom: AtomicU64::new(0),
    top: AtomicU64::new(0),
    updates: AtomicU64::new(0),
    geometries: AtomicU64::new(0),
    triangles: AtomicU64::new(0),
    boxes: AtomicU64::new(0),
    instances: AtomicU64::new(0),
    prebuilt: AtomicU64::new(0),
    prebuilt_triangles: AtomicU64::new(0),
    copies: [const { AtomicU64::new(0) }; 6],
    early: AtomicU64::new(0),
    early_refused: AtomicU64::new(0),
    early_undone: AtomicU64::new(0),
    early_copies: [const { AtomicU64::new(0) }; 2],
};

/// The standing counts of [`MADE`] as one report took them: both of its
/// lines say them, and a count that is taken is zero for whoever takes it
/// next.
struct Taken {
    bottom: u64,
    top: u64,
    updates: u64,
    instances: u64,
    /// By copy mode, as [`Made::copies`].
    copies: [u64; 6],
}

/// Since the last line: our own time on the title's threads around its
/// builder calls (ns), beside the library's ([`Counts::nanos`]): the lengths
/// asked again and the size slots kept for each batch ([`extents`], and with
/// `VICTORY_BVH_STATS` the geometry read there), and each copy's length
/// looked up and told to the GPU side.
static OURS_NANOS: AtomicU64 = AtomicU64::new(0);

/// `took` as nanoseconds for the sums.
fn nanos(took: Duration) -> u64 {
    u64::try_from(took.as_nanos()).unwrap_or(u64::MAX)
}

/// The frame the lines were last written in.
static REPORTED_FRAME: AtomicU64 = AtomicU64::new(0);

/// How many geometries of each kind of description were seen since the last
/// line, in the order they first came. The keys stay, so the first
/// description of each is said once in a run.
struct Formats {
    seen: Vec<(u32, u64)>,
    /// Those of kinds past [`FORMATS_MOST`].
    other: u64,
}

impl Formats {
    const fn new() -> Self {
        Self { seen: Vec::new(), other: 0 }
    }

    /// `n` geometries of kind `key`. True if it is the first of its kind.
    fn add(&mut self, key: u32, n: u64) -> bool {
        if let Some(entry) = self.seen.iter_mut().find(|e| e.0 == key) {
            entry.1 += n;
            return false;
        }
        if self.seen.len() < FORMATS_MOST {
            self.seen.push((key, n));
            return true;
        }
        self.other += n;
        false
    }

    /// The counts per frame as text, and back to zero.
    fn take(&mut self, frames: f64) -> String {
        let mut parts = Vec::new();
        for (key, n) in &mut self.seen {
            let name = match *key {
                UNREAD_KEY => "unread".to_string(),
                0x0100_0000 => "boxes".to_string(),
                k => format!("v{}/i{}", k >> 8, k & 0xFF),
            };
            if *n > 0 {
                parts.push(format!("{name} x{:.1}", *n as f64 / frames));
            }
            *n = 0;
        }
        if self.other > 0 {
            parts.push(format!("other x{:.1}", self.other as f64 / frames));
        }
        self.other = 0;
        if parts.is_empty() { "none".to_string() } else { parts.join(", ") }
    }
}

static FORMATS: Mutex<Formats> = Mutex::new(Formats::new());

/// `n` geometries of kind `key` were read; the first of a kind is said once,
/// whole, since the layout is a guess until a run shows it.
fn count_format(key: u32, n: u64, first: Option<&GeometryDesc>, inputs: &Inputs) {
    let new = FORMATS.lock().unwrap_or_else(|e| e.into_inner()).add(key, n);
    if !new {
        return;
    }
    let Some(d) = first else { return };
    tracing::info!(
        kind = d.kind,
        flags = d.flags,
        transform = format_args!("{:#x}", d.transform),
        index_format = d.index_format,
        vertex_format = d.vertex_format,
        index_count = d.index_count,
        vertex_count = d.vertex_count,
        indices = format_args!("{:#x}", d.indices),
        vertices = format_args!("{:#x}", d.vertices),
        vertex_stride = d.vertex_stride,
        plausible = d.plausible(),
        build_flags = format_args!("{:#x}", inputs.flags),
        geometries = inputs.count,
        layout = inputs.layout,
        "ray tracing: a geometry description of a new kind, read as Direct3D's 56 bytes (VICTORY_BVH_STATS)"
    );
}

/// `VICTORY_RT_NATIVE=1`: the title's ray tracing with the builder's calls
/// through here. Read once; the imports are bound before the title runs.
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_RT_NATIVE").is_some_and(|v| v == "1"))
}

/// `VICTORY_RT_TRACE=1`: the first calls of each kind are logged in full.
fn traced() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_RT_TRACE").is_some_and(|v| v == "1"))
}

/// `VICTORY_BVH_STATS=1` (with `VICTORY_RT_NATIVE=1`; off; read once): the
/// card's time for what each kind of builder call records (timestamps around
/// the call in the title's list), what the builds are made of per frame (one
/// line every ten seconds), and one line for the first geometry description of
/// each kind. Unset: no geometry is read, nothing is recorded, and only the
/// standing line is written.
fn stats_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_BVH_STATS").is_some_and(|v| v == "1"))
}

/// Calls of each kind logged in full, at most.
const TRACED: u64 = 12;
/// Bytes of a description of unknown length that are logged, at most.
const PEEK: usize = 256;

/// Binds the title's imports of [`BUILDER_DLL`] to the functions here when
/// `VICTORY_RT_NATIVE=1`, keeping what `inner` binds them to (the title's own
/// DLL) for them to call; otherwise binds as `inner` does.
pub struct Interpose<'a> {
    pub inner: &'a dyn ImportResolver,
}

impl ImportResolver for Interpose<'_> {
    fn resolve(&self, dll: &str, symbol: &ImportSymbol) -> Resolution {
        let found = self.inner.resolve(dll, symbol);
        if !dll.eq_ignore_ascii_case(BUILDER_DLL) || !on() {
            return found;
        }
        // Only what the title's DLL itself provides is wrapped: a stub for a
        // missing function has nothing behind it to call.
        match (&found, symbol) {
            (&Resolution::Found { address, provenance: Provenance::Title }, ImportSymbol::Name { name, .. }) => {
                match interpose(name, address) {
                    Some(ours) => Resolution::Found { address: ours, provenance: Provenance::Hle },
                    None => found,
                }
            }
            _ => found,
        }
    }
}

/// Keeps `original` as the title's `name` and gives ours, if we have one.
fn interpose(name: &str, original: usize) -> Option<usize> {
    let i = NAMES.iter().position(|n| *n == name)?;
    if original == 0 {
        return None;
    }
    ORIGINALS[i].store(original, Relaxed);
    let ours = [
        construct as *const () as usize,
        destroy as *const () as usize,
        build_batched as *const () as usize,
        copy_structure as *const () as usize,
        prebuild_info as *const () as usize,
        rehydrate_batched as *const () as usize,
        set_morton as *const () as usize,
    ][i];
    tracing::info!(
        kind = KINDS[i],
        original = format_args!("{original:#x}"),
        "ray tracing: the title's call of its structure builder goes through ours (VICTORY_RT_NATIVE)"
    );
    Some(ours)
}

fn original(i: usize) -> Option<*const ()> {
    let address = ORIGINALS.get(i)?.load(Relaxed);
    (address != 0).then_some(address as *const ())
}

/// Says once, when the title's imports are bound, how many of its seven
/// builder calls go through ours (with `VICTORY_RT_NATIVE=1`; nothing
/// without). The lengths of structures and scratch memory come from the
/// build call and the prebuild function, the size slots from the build and
/// the copy: a build of the title that imports fewer leaves those incomplete,
/// and the log should say so at the start and not by what goes wrong later.
pub fn bound() {
    if !on() {
        return;
    }
    let missing: Vec<&str> = KINDS.iter().enumerate().filter(|(i, _)| original(*i).is_none()).map(|(_, kind)| *kind).collect();
    if missing.is_empty() {
        tracing::info!("ray tracing: all seven of the title's builder calls go through ours (VICTORY_RT_NATIVE)");
    } else {
        tracing::warn!(
            bound = KINDS.len() - missing.len(),
            missing = ?missing,
            "ray tracing: not all seven of the title's builder calls go through ours (another build of the title, or one that \
             does not import them from its own library): the lengths and the size slots the layer takes from the missing calls \
             are then incomplete (VICTORY_RT_NATIVE)"
        );
    }
}

/// One of ours was called and the title's own function `i` is not there to
/// call (it should not happen: an import is bound to ours only with the
/// title's kept). Said once a kind; the caller then returns without it.
fn unbound(i: usize) {
    static SAID: [std::sync::atomic::AtomicBool; 7] = [const { std::sync::atomic::AtomicBool::new(false) }; 7];
    let Some(said) = SAID.get(i) else { return };
    if !said.swap(true, Relaxed) {
        tracing::error!(kind = KINDS[i], "ray tracing: the title's own builder function is not bound; its call is left out");
    }
}

/// Since the last report: calls of each kind, the structures they named, and
/// the time the title's DLL took for them on the calling thread (ns).
struct Counts {
    calls: [AtomicU64; 7],
    structures: [AtomicU64; 7],
    nanos: [AtomicU64; 7],
    /// Calls of each kind since the start (for [`TRACED`]).
    ever: [AtomicU64; 7],
}

static COUNTS: Counts = Counts {
    calls: [const { AtomicU64::new(0) }; 7],
    structures: [const { AtomicU64::new(0) }; 7],
    nanos: [const { AtomicU64::new(0) }; 7],
    ever: [const { AtomicU64::new(0) }; 7],
};

/// When the counts were last reported.
static REPORTED: Mutex<Option<Instant>> = Mutex::new(None);
/// How often they are.
const REPORT: Duration = Duration::from_secs(10);

/// Notes a call of kind `i` that named `structures` and took `took`; whether
/// it is one of the first, to be logged in full.
fn note(i: usize, structures: u64, took: Duration) {
    if i >= KINDS.len() {
        return;
    }
    COUNTS.calls[i].fetch_add(1, Relaxed);
    COUNTS.structures[i].fetch_add(structures, Relaxed);
    COUNTS.nanos[i].fetch_add(nanos(took), Relaxed);
    report();
}

/// Whether this call of kind `i` is logged in full (the first of them, with
/// `VICTORY_RT_TRACE=1`).
fn first(i: usize) -> bool {
    let Some(ever) = COUNTS.ever.get(i) else { return false };
    let n = ever.fetch_add(1, Relaxed);
    traced() && n < TRACED
}

/// Every ten seconds, the standing line: what the title asked of the builder
/// since the last one and what was traced with it, a second and a frame, and
/// what recording it cost the calling threads, in the title's library and in
/// our own code around it.
fn report() {
    // (Not waited for: another thread's call reports as well.)
    let Ok(mut last) = REPORTED.try_lock() else { return };
    let now = Instant::now();
    let since = match *last {
        Some(at) => now.duration_since(at),
        None => {
            *last = Some(now);
            // (The frames are counted from the same moment as the seconds.)
            REPORTED_FRAME.store(victory_gpu::frames_begun(), Relaxed);
            return;
        }
    };
    if since < REPORT {
        return;
    }
    *last = Some(now);
    drop(last);
    let seconds = since.as_secs_f64().max(1e-3);
    let frame = victory_gpu::frames_begun();
    let frames = frame.saturating_sub(REPORTED_FRAME.swap(frame, Relaxed)).max(1) as f64;
    let take = |a: &AtomicU64| a.swap(0, Relaxed);
    // What the calls named, as the title counted them.
    let (built, unpacked) = (take(&COUNTS.structures[BUILD]), take(&COUNTS.structures[REHYDRATE]));
    // What the builds and copies were, from their descriptions: taken here,
    // once, for this line and the stats line.
    let made = Taken {
        bottom: take(&MADE.bottom),
        top: take(&MADE.top),
        updates: take(&MADE.updates),
        instances: take(&MADE.instances),
        copies: [0, 1, 2, 3, 4, 5].map(|mode| take(&MADE.copies[mode])),
    };
    // Tracing itself: the dispatches and draws whose programs read the
    // structures by address (counted by the GPU side, quiet calls too).
    let [walks, draws] = victory_gpu::structures_walked();
    // The four kinds that come every frame, then the time of all seven in the
    // title's library, and ours beside it.
    let calls: u64 = [BUILD, REHYDRATE, PREBUILD, COPY].iter().map(|&i| take(&COUNTS.calls[i])).sum();
    let library: u64 = COUNTS.nanos.iter().map(take).sum();
    let ours = take(&OURS_NANOS);
    let a_frame = |n: u64| n as f64 / frames;
    tracing::info!(
        "ray tracing (VICTORY_RT_NATIVE), over {frames:.0} frames in {seconds:.1} s: structures built {:.1}/s ({:.2} a frame: \
         {:.2} bottom, {:.2} top, {:.2} of them updates), {:.0} instances a top level; unpacked {:.1}/s; copies a frame: \
         compact {:.2}, clone {:.2}, other {:.2}; traced: {:.1} dispatches and {:.1} draws a frame walk the structures; \
         {:.1} calls/s of the builder, {:.3} ms/s in the title's library and {:.3} ms/s in ours, on the title's threads",
        built as f64 / seconds,
        a_frame(built),
        a_frame(made.bottom),
        a_frame(made.top),
        a_frame(made.updates),
        made.instances as f64 / made.top.max(1) as f64,
        unpacked as f64 / seconds,
        a_frame(made.copies[1]),
        a_frame(made.copies[0]),
        a_frame(made.copies[2..].iter().sum()),
        a_frame(walks),
        a_frame(draws),
        calls as f64 / seconds,
        library as f64 / 1e6 / seconds,
        ours as f64 / 1e6 / seconds,
    );
    if stats_on() || victory_gpu::structure_sizes_early() {
        stats_line(frames, &made);
    }
}

/// The line of `VICTORY_BVH_STATS` and `VICTORY_BVH_SIZE_EARLY`, per frame
/// over the `frames` since the last one, with the standing counts the report
/// took (`made`). The card's milliseconds are of calls recorded at least
/// eight frames before (their lists have run by then), so they lag the counts
/// beside them, and each kind's time is an upper bound: card work that is
/// still running when a call's first stamp is written counts in that call.
/// That holds for `trace` as well, which is not a call of the builder but
/// every dispatch that walks the structures, stamped by the GPU side.
fn stats_line(frames: f64, made: &Taken) {
    let take = |a: &AtomicU64| a.swap(0, Relaxed);
    let per = |a: &AtomicU64| take(a) as f64 / frames;
    let held = victory_gpu::structure_sizes_held();
    // What became of the sizes written early (only with the switch).
    let early = if victory_gpu::structure_sizes_early() {
        format!(
            "; sizes written early {:.1}, not written {:.1}, changed by the library's call {}, copies that found them {} and not {}, \
             writes held back {}, other builder writers {}",
            per(&MADE.early),
            per(&MADE.early_refused),
            take(&MADE.early_undone),
            take(&MADE.early_copies[0]),
            take(&MADE.early_copies[1]),
            held[0],
            held[1]
        )
    } else {
        String::new()
    };
    if !stats_on() {
        tracing::info!("ray tracing (VICTORY_BVH_SIZE_EARLY): {}", early.trim_start_matches("; "));
        return;
    }
    let card = victory_gpu::call_stamps_taken();
    let kinds: Vec<String> = STAMP_NAMES
        .iter()
        .enumerate()
        .map(|(k, name)| format!("{name} {:.2} ({:.1})", card.ms[k] / frames, card.read[k] as f64 / frames))
        .collect();
    let prebuilt = take(&MADE.prebuilt) as f64 / take(&MADE.prebuilt_triangles).max(1) as f64;
    let copies = made.copies.map(|n| n as f64 / frames);
    let formats = FORMATS.lock().unwrap_or_else(|e| e.into_inner()).take(frames);
    tracing::info!(
        "ray tracing (VICTORY_BVH_STATS), per frame over {frames:.0}: card ms {}, {} stamps not read; \
         builds {:.1} bottom, {:.1} top, {:.1} updates; {:.1} geometries, {:.0} triangles, {:.0} boxes, {:.0} instances; \
         prebuild {prebuilt:.0} B a triangle; \
         copies clone {:.1}, compact {:.1}, decode {:.1}, serialise {:.1}, deserialise {:.1}, other {:.1}; descriptions {formats}{early}",
        kinds.join(", "),
        card.lost,
        made.bottom as f64 / frames,
        made.top as f64 / frames,
        made.updates as f64 / frames,
        per(&MADE.geometries),
        per(&MADE.triangles),
        per(&MADE.boxes),
        made.instances as f64 / frames,
        copies[0],
        copies[1],
        copies[2],
        copies[3],
        copies[4],
        copies[5],
    );
}

/// The bytes at `at` up to the end of its 4 KiB page, `most` of them at most:
/// what of a description can be read without knowing how long it is.
fn peek<'a>(at: *const u8, most: usize) -> &'a [u8] {
    if at.is_null() {
        return &[];
    }
    let left = 4096 - (at as usize & 4095);
    // SAFETY: a description the title passes is readable at `at`, and a page
    // that is readable at one byte is readable to its end.
    unsafe { std::slice::from_raw_parts(at, left.min(most)) }
}

/// `bytes` as dwords, eight to a line, each line with its byte offset.
fn dwords(bytes: &[u8]) -> String {
    let mut text = String::new();
    for (line, row) in bytes.chunks(32).enumerate() {
        text.push_str(&format!("\n    +{:#05x}:", line * 32));
        for word in row.chunks_exact(4) {
            let word = u32::from_le_bytes([word[0], word[1], word[2], word[3]]);
            text.push_str(&format!(" {word:08x}"));
        }
    }
    text
}

/// The title's builder object is made: `flag` is the constructor's second
/// argument (not named publicly).
extern "system" fn construct(this: *mut c_void, device: *mut c_void, flag: u8) -> *mut c_void {
    let Some(f) = original(CONSTRUCT) else {
        tracing::error!("ray tracing: the structure builder's constructor is not bound; the title's object is left as it is");
        return this;
    };
    let started = Instant::now();
    // SAFETY: the title's own constructor, with the title's arguments.
    let made = unsafe { std::mem::transmute::<*const (), Construct>(f)(this, device, flag) };
    note(CONSTRUCT, 0, started.elapsed());
    tracing::info!(
        object = format_args!("{:#x}", this as usize),
        device = format_args!("{:#x}", device as usize),
        flag,
        "ray tracing: the title made its structure builder"
    );
    made
}

extern "system" fn destroy(this: *mut c_void) {
    let Some(f) = original(DESTROY) else {
        unbound(DESTROY);
        return;
    };
    let started = Instant::now();
    // SAFETY: the title's own destructor, on the title's object.
    unsafe { std::mem::transmute::<*const (), Destroy>(f)(this) };
    note(DESTROY, 0, started.elapsed());
}

/// `count` builds recorded on `list`, described by the console's batched
/// descriptions at `descs` ([`BatchedDesc`]; when traced, the first of
/// them are logged as read and as dwords, with the facts each asks back).
extern "system" fn build_batched(this: *mut c_void, list: *mut c_void, count: u32, descs: *const c_void) {
    let Some(f) = original(BUILD) else {
        unbound(BUILD);
        return;
    };
    if first(BUILD) {
        let shown = (count as usize).min(4);
        let batch = descs.cast::<BatchedDesc>();
        // SAFETY: `count` descriptions at `descs`, as the title says; null is skipped.
        let some: Vec<BatchedDesc> = if batch.is_null() {
            Vec::new()
        } else {
            (0..shown).map(|n| unsafe { batch.add(n).read_unaligned() }).collect()
        };
        // What each asks back: read through `peek`, which stops at the end
        // of the page (the count is the title's and is not trusted).
        let asked: Vec<Vec<PostbuildDesc>> = some
            .iter()
            .map(|d| {
                let bytes = peek(d.postbuild as *const u8, (d.postbuild_count as usize).min(4) * size_of::<PostbuildDesc>());
                bytes
                    .chunks_exact(size_of::<PostbuildDesc>())
                    // SAFETY: sixteen readable bytes, read unaligned as plain integers.
                    .map(|c| unsafe { c.as_ptr().cast::<PostbuildDesc>().read_unaligned() })
                    .collect()
            })
            .collect();
        tracing::info!(
            list = format_args!("{:#x}", list as usize),
            count,
            descs = format_args!("{:#x}", descs as usize),
            some = format_args!("{some:x?}"),
            asked = format_args!("{asked:x?}"),
            "ray tracing trace: build batched{}",
            dwords(peek(descs.cast(), PEEK))
        );
        // What the first build is made of: its geometry descriptions (a
        // bottom level's; the console's layout of them is not known to be
        // the PC's) or the start of its instances (a top level's), as
        // dwords. The title's memory, which its builder reads on the CPU
        // for the sizes.
        if let Some(first) = some.first() {
            tracing::info!(
                kind = first.build.inputs.kind,
                count = first.build.inputs.count,
                layout = first.build.inputs.layout,
                "ray tracing trace: the first build's inputs{}",
                dwords(peek(first.build.inputs.descs as *const u8, PEEK))
            );
        }
    }
    // (Timed as ours: the library's size calculation is asked a second time
    // in there, per build, and that call is in no other number.)
    let ours = Instant::now();
    let seen = extents(this, descs.cast(), count);
    OURS_NANOS.fetch_add(nanos(ours.elapsed()), Relaxed);
    // The card's time for the calls the library records here, by what the
    // batch builds (stamps in the title's list, around the call).
    let stamp = stats_on().then(|| victory_gpu::call_stamp_begin(list.cast_const(), seen.stamp())).flatten();
    let started = Instant::now();
    // SAFETY: the title's own function, with the title's arguments.
    unsafe { std::mem::transmute::<*const (), Build>(f)(this, list, count, descs) };
    let took = started.elapsed();
    if let Some(stamp) = stamp {
        victory_gpu::call_stamp_end(list.cast_const(), stamp);
    }
    // The size written early must still be there: the call records for the
    // card and should not touch the title's memory.
    if let Some((slot, size)) = seen.early {
        // SAFETY: the buffer `structure_size_early` found and wrote a moment ago, 8-aligned.
        let now = unsafe { (slot as *const u64).read_volatile() };
        if now != size {
            MADE.early_undone.fetch_add(1, Relaxed);
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::warn!("ray tracing: the library's build call changed a size written early (VICTORY_BVH_SIZE_EARLY)"));
        }
    }
    note(BUILD, u64::from(count), took);
}

/// Builds of one batch looked at for their extents, at most (the title's
/// batches are of 16).
const BATCH_MOST: u32 = 4096;

/// By a built structure's address: the title address its build was told to
/// store the compacted size at (the first fact of its `PostbuildDesc`s that
/// is of kind 0). Read again when the structure is copied.
static SIZE_SLOTS: Mutex<std::collections::BTreeMap<u64, u64>> = Mutex::new(std::collections::BTreeMap::new());
/// Slots kept at most; past it all are let go (a copy whose slot is not
/// known is sized by the GPU side's guess, as without this).
const SLOTS_MOST: usize = 1 << 16;

/// Top-level builds and updates logged in full, at most, each.
const TRACED_LATE: u64 = 4;
/// Top-level builds and updates seen since the start (for [`TRACED_LATE`]).
static LATE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// With `VICTORY_RT_TRACE=1`: the first top-level builds and the first
/// updates of a run are logged whenever they come, as the first build calls
/// are: the description as dwords and the start of what it is made of (a top
/// level's instances, a bottom level's geometry descriptions). The first
/// [`TRACED`] build calls of every traced run were bottom levels built anew,
/// so neither a top level nor an update was ever seen whole.
///
/// `desc` is our copy of the title's description. What it points at is title
/// memory that nothing here has read yet, so it is read through the kernel
/// (an address that is not mapped fails and is said), up to the end of its
/// page: [`PEEK`] bytes at most, into the stack, only for the log.
fn trace_late(desc: &BatchedDesc) {
    let build = desc.build;
    let top = build.inputs.kind == TOP_LEVEL;
    let update = build.inputs.flags & PERFORM_UPDATE != 0 && build.source != 0;
    // (Both counted before either is asked: a top level that is an update is
    // one of the first of each.)
    let first_top = top && LATE[0].fetch_add(1, Relaxed) < TRACED_LATE;
    let first_update = update && LATE[1].fetch_add(1, Relaxed) < TRACED_LATE;
    if !first_top && !first_update {
        return;
    }
    // SAFETY: a description is 80 bytes of plain integers without padding (the sizes are asserted), read where our copy lies.
    let whole = unsafe { std::slice::from_raw_parts(std::ptr::from_ref(desc).cast::<u8>(), size_of::<BatchedDesc>()) };
    let at = build.inputs.descs;
    let mut made_of = [0u8; PEEK];
    let len = PEEK.min(4096 - (at & 4095) as usize);
    let inputs = if victory_gpu::read_title_memory(at, &mut made_of[..len]) {
        dwords(&made_of[..len])
    } else {
        " (not readable)".to_string()
    };
    tracing::info!(
        level = if top { "top" } else { "bottom" },
        update,
        dest = format_args!("{:#x}", build.dest),
        source = format_args!("{:#x}", build.source),
        scratch = format_args!("{:#x}", build.scratch),
        flags = format_args!("{:#x}", build.inputs.flags),
        count = build.inputs.count,
        layout = build.inputs.layout,
        descs = format_args!("{at:#x}"),
        "ray tracing trace: one of the first top-level builds or updates, its description{}\n  then what it is made of (a top level's instances, a bottom level's geometries){inputs}",
        dwords(whole)
    );
}

/// Files the size slot a build names under the structure's address.
///
/// A build that names no slot lets go of the one an earlier build at the same
/// address named: structure memory is reused, and a copy of this structure
/// would otherwise be sized by what the other one's slot holds, another
/// structure's size. An update in place (`PERFORM_UPDATE`, its source its
/// own address) is not another structure: it is the one the slot was named
/// for, nothing in the update writes the slot, and the title's compaction of
/// it can come a frame or two after it, so its slot is kept.
fn note_slot(slots: &mut std::collections::BTreeMap<u64, u64>, build: &BuildDesc, slot: Option<u64>) {
    if let Some(at) = slot {
        // (Past the most kept, all are let go, as `SLOTS_MOST` says.)
        if slots.len() >= SLOTS_MOST {
            slots.clear();
        }
        slots.insert(build.dest, at);
        return;
    }
    let in_place = build.inputs.flags & PERFORM_UPDATE != 0 && build.source == build.dest;
    if !in_place {
        slots.remove(&build.dest);
    }
}

/// Tells the GPU side how long each structure and each scratch memory of a
/// batch is, before the builder's dispatches for it are recorded
/// (`victory_gpu::structure_extent`): the dispatches name both by their
/// start alone. The lengths are the builder's own, from the calculation the
/// title used to allocate them (asked again here: it runs on the CPU and
/// records nothing).
///
/// What the batch is made of comes back (`Seen`) and is counted for the
/// standing line (levels, updates, a top level's instances: all from the
/// inputs read here anyway). With
/// `VICTORY_BVH_SIZE_EARLY` the prebuild size is also stored into each size
/// slot here, on the title's thread, before the library's call is recorded;
/// with `VICTORY_BVH_STATS` the geometry descriptions are read (the library
/// has just read them itself) and counted.
fn extents(this: *mut c_void, batch: *const BatchedDesc, count: u32) -> Seen {
    let mut seen = Seen::default();
    let Some(sizes) = original(PREBUILD) else {
        // (No lengths and no slots for this batch: said, since every copy
        // and every root view of it is then sized by a guess.)
        unbound(PREBUILD);
        return seen;
    };
    if batch.is_null() {
        return seen;
    }
    // Both switches are read once; the batch's sums are added to the
    // statics once, after the loop.
    let early = victory_gpu::structure_sizes_early();
    let stats = stats_on();
    let (mut early_written, mut early_refused) = (0u64, 0u64);
    let (mut geometries, mut triangles, mut boxes, mut instances) = (0u64, 0u64, 0u64, 0u64);
    let (mut prebuilt, mut prebuilt_triangles) = (0u64, 0u64);
    for n in 0..count.min(BATCH_MOST) as usize {
        // SAFETY: `count` descriptions at `batch`, as the title says.
        let desc = unsafe { batch.add(n).read_unaligned() };
        let build = desc.build;
        if build.dest == 0 {
            continue;
        }
        // Where the compacted size is to be stored, for the copy to come.
        let asked = peek(desc.postbuild as *const u8, (desc.postbuild_count as usize).min(4) * size_of::<PostbuildDesc>());
        let slot = asked
            .chunks_exact(size_of::<PostbuildDesc>())
            // SAFETY: sixteen readable bytes, read unaligned as plain integers.
            .map(|c| unsafe { c.as_ptr().cast::<PostbuildDesc>().read_unaligned() })
            .find(|fact| fact.kind == 0 && fact.dest != 0);
        // The slot is filed by the structure's address (one lock either way).
        note_slot(&mut SIZE_SLOTS.lock().unwrap_or_else(|e| e.into_inner()), &build, slot.map(|fact| fact.dest));
        let mut needs = PrebuildInfo::default();
        // SAFETY: the title's own function, as the title calls it (no stream
        // description in any call seen), on a copy of the title's inputs.
        unsafe { std::mem::transmute::<*const (), Prebuild>(sizes)(this, &raw const build.inputs, std::ptr::null(), &raw mut needs) };
        victory_gpu::structure_extent(build.dest, needs.result);
        if build.scratch != 0 {
            // (An update has a scratch size of its own; the larger covers both.)
            victory_gpu::structure_extent(build.scratch, needs.scratch.max(needs.update_scratch));
        }
        // What it is: top or bottom level (a top level's count is of its
        // instances), a build or an update of one.
        if build.inputs.kind == TOP_LEVEL {
            seen.top += 1;
            instances += u64::from(build.inputs.count);
        } else if build.inputs.kind == BOTTOM_LEVEL {
            seen.bottom += 1;
        }
        if build.inputs.flags & PERFORM_UPDATE != 0 && build.source != 0 {
            seen.updates += 1;
        }
        // (With `VICTORY_RT_TRACE`: the first top levels and updates, whole.)
        if traced() {
            trace_late(&desc);
        }
        // The prebuild size is never smaller than the compacted size: put
        // it where the title will read the compacted size, now, so that a
        // read before our submission lands finds room to spare.
        if early && let Some(fact) = slot {
            if victory_gpu::structure_size_early(fact.dest, needs.result) {
                early_written += 1;
                seen.early.get_or_insert((fact.dest, needs.result));
            } else {
                early_refused += 1;
            }
        }
        if !stats {
            continue;
        }
        if build.inputs.kind == BOTTOM_LEVEL {
            // The geometries, one description of each; a run of the same
            // kind is counted with one lock.
            let read = build.inputs.count.min(GEOMETRIES_MOST);
            let (mut sum, mut every) = (0u64, read > 0);
            let mut run: Option<(u32, u64, Option<GeometryDesc>)> = None;
            for g in 0..read {
                let desc = geometry(&build.inputs, g);
                let (key, tris) = match &desc {
                    Some(d) => (d.key(), d.triangles()),
                    None => (UNREAD_KEY, 0),
                };
                sum += tris;
                boxes += desc.as_ref().map_or(0, GeometryDesc::boxes);
                every &= tris > 0;
                if run.as_ref().is_some_and(|r| r.0 == key)
                    && let Some(r) = run.as_mut()
                {
                    r.1 += 1;
                } else {
                    if let Some((k, len, first)) = run.take() {
                        count_format(k, len, first.as_ref(), &build.inputs);
                    }
                    run = Some((key, 1, desc));
                }
            }
            if let Some((k, len, first)) = run {
                count_format(k, len, first.as_ref(), &build.inputs);
            }
            geometries += u64::from(read);
            triangles += sum;
            if every && sum > 0 {
                prebuilt += needs.result;
                prebuilt_triangles += sum;
            }
        }
    }
    // The standing counts, of every run: four sums a batch, from inputs that
    // were read for the lengths.
    MADE.bottom.fetch_add(u64::from(seen.bottom), Relaxed);
    MADE.top.fetch_add(u64::from(seen.top), Relaxed);
    MADE.updates.fetch_add(u64::from(seen.updates), Relaxed);
    MADE.instances.fetch_add(instances, Relaxed);
    if stats {
        MADE.geometries.fetch_add(geometries, Relaxed);
        MADE.triangles.fetch_add(triangles, Relaxed);
        MADE.boxes.fetch_add(boxes, Relaxed);
        MADE.prebuilt.fetch_add(prebuilt, Relaxed);
        MADE.prebuilt_triangles.fetch_add(prebuilt_triangles, Relaxed);
    }
    if early {
        MADE.early.fetch_add(early_written, Relaxed);
        MADE.early_refused.fetch_add(early_refused, Relaxed);
    }
    seen
}

/// A structure copied (or compacted, by `mode`) from `source` to `dest`, both
/// title addresses, recorded on `list`.
extern "system" fn copy_structure(this: *mut c_void, list: *mut c_void, dest: u64, source: u64, mode: i32) {
    let Some(f) = original(COPY) else {
        unbound(COPY);
        return;
    };
    if first(COPY) {
        tracing::info!(
            list = format_args!("{:#x}", list as usize),
            dest = format_args!("{dest:#x}"),
            source = format_args!("{source:#x}"),
            mode,
            "ray tracing trace: copy"
        );
    }
    // The copy's length, by its mode. A compaction is as long as the
    // compacted size the title read back from the slot its build named
    // (`SIZE_SLOTS`); the GPU side reads it there. A clone is as long as its
    // source, by Direct3D's contract: the source's whole extent is noted for
    // `dest` (a clone of a compacted copy is as long as that copy's noted
    // size). The other modes (decode, serialise, deserialise) write layouts
    // whose length the title's own size calls give, which nothing here
    // asks: nothing is noted and their dispatches are sized by the guess.
    // Only compactions were ever seen (204 traced copies, all mode 1).
    // (Timed as ours, with the batches' lengths: once a copy.)
    let ours = Instant::now();
    let (slot, sized) = match mode {
        COPY_COMPACT => {
            let slot = SIZE_SLOTS.lock().unwrap_or_else(|e| e.into_inner()).get(&source).copied().unwrap_or(0);
            (slot, victory_gpu::structure_copied(dest, source, slot))
        }
        COPY_CLONE => {
            let whole = victory_gpu::structure_extent_from(source);
            if let Some(whole) = whole {
                victory_gpu::structure_extent(dest, whole);
            }
            (0, whole)
        }
        _ => (0, None),
    };
    OURS_NANOS.fetch_add(nanos(ours.elapsed()), Relaxed);
    if traced() && COUNTS.ever[COPY].load(Relaxed) <= 64 {
        tracing::info!(
            dest = format_args!("{dest:#x}"),
            source = format_args!("{source:#x}"),
            slot = format_args!("{slot:#x}"),
            whole = ?victory_gpu::structure_extent_from(source),
            mode,
            sized = ?sized,
            "ray tracing trace: a copy's length, a compaction's from the size the title read, a clone's its source's (none: what the slot held was not a size of this structure, the source's length is not known, or the mode is not sized)"
        );
    }
    // (Counted in every run: the standing line says the copies by mode.)
    let by_mode = usize::try_from(mode).ok().filter(|m| *m <= 4).unwrap_or(5);
    MADE.copies[by_mode].fetch_add(1, Relaxed);
    // Whether the size written early was still in the slot when the copy was
    // recorded: the size the copy is made by is the whole structure's then.
    if slot != 0 && victory_gpu::structure_sizes_early() {
        let found = sized.is_some() && sized == victory_gpu::structure_extent_from(source);
        MADE.early_copies[usize::from(!found)].fetch_add(1, Relaxed);
    }
    let stamp = stats_on()
        .then(|| victory_gpu::call_stamp_begin(list.cast_const(), if mode == COPY_COMPACT { STAMP_COMPACT } else { STAMP_COPY }))
        .flatten();
    let started = Instant::now();
    // SAFETY: the title's own function, with the title's arguments.
    unsafe { std::mem::transmute::<*const (), Copy>(f)(this, list, dest, source, mode) };
    let took = started.elapsed();
    if let Some(stamp) = stamp {
        victory_gpu::call_stamp_end(list.cast_const(), stamp);
    }
    note(COPY, 1, took);
}

/// The sizes a build of `inputs` needs at most, stored at `info` (computed
/// on the CPU by the title's DLL; nothing is recorded).
extern "system" fn prebuild_info(this: *mut c_void, inputs: *const Inputs, stream: *const c_void, info: *mut PrebuildInfo) {
    let Some(f) = original(PREBUILD) else {
        // (Nothing is stored at `info`: the title is not told sizes we do not know.)
        unbound(PREBUILD);
        return;
    };
    let started = Instant::now();
    // SAFETY: the title's own function, with the title's arguments.
    unsafe { std::mem::transmute::<*const (), Prebuild>(f)(this, inputs, stream, info) };
    note(PREBUILD, 1, started.elapsed());
    if first(PREBUILD) {
        // SAFETY: the title's description, read where it is; null is skipped.
        let asked = (!inputs.is_null()).then(|| unsafe { inputs.read_unaligned() });
        // SAFETY: what the title's function has just stored; null is skipped.
        let needs = (!info.is_null()).then(|| unsafe { info.read_unaligned() });
        tracing::info!(
            ?asked,
            ?needs,
            stream = format_args!("{:#x}", stream as usize),
            "ray tracing trace: prebuild info{}",
            dwords(peek(stream.cast(), 64))
        );
    }
}

/// `count` packed structures unpacked, recorded on `list`: each of `descs`
/// names where the packed bytes are and where the structure goes; `more` is
/// an array of one value a structure (not named publicly).
extern "system" fn rehydrate_batched(
    this: *mut c_void,
    list: *mut c_void,
    count: u32,
    descs: *const BuildDesc,
    more: *const u64,
) -> i32 {
    // (E_NOTIMPL: the title is told the structures were not unpacked.)
    let Some(f) = original(REHYDRATE) else {
        unbound(REHYDRATE);
        return 0x8000_4001_u32 as i32;
    };
    if first(REHYDRATE) {
        let shown = (count as usize).min(4);
        // SAFETY: `count` descriptions at `descs`, as the title says; null is skipped.
        let some: Vec<BuildDesc> = if descs.is_null() {
            Vec::new()
        } else {
            (0..shown).map(|n| unsafe { descs.add(n).read_unaligned() }).collect()
        };
        tracing::info!(
            list = format_args!("{:#x}", list as usize),
            count,
            ?some,
            "ray tracing trace: rehydrate batched, descriptions then the second array{}{}",
            dwords(peek(descs.cast(), shown * size_of::<BuildDesc>())),
            dwords(peek(more.cast(), shown * 8))
        );
    }
    let stamp = stats_on().then(|| victory_gpu::call_stamp_begin(list.cast_const(), STAMP_REHYDRATE)).flatten();
    let started = Instant::now();
    // SAFETY: the title's own function, with the title's arguments.
    let result = unsafe { std::mem::transmute::<*const (), Rehydrate>(f)(this, list, count, descs, more) };
    let took = started.elapsed();
    if let Some(stamp) = stamp {
        victory_gpu::call_stamp_end(list.cast_const(), stamp);
    }
    note(REHYDRATE, u64::from(count), took);
    if result < 0 {
        tracing::warn!(result = format_args!("{result:#x}"), count, "ray tracing: the title's builder refused to unpack structures");
    }
    result
}

extern "system" fn set_morton(this: *mut c_void, wide: u8) {
    let Some(f) = original(MORTON) else {
        unbound(MORTON);
        return;
    };
    // (The title sets it around every batch: only the first few are logged.)
    if first(MORTON) {
        tracing::info!(wide, "ray tracing trace: the title sets the builder's Morton codes to 64 bits (1) or 32 (0)");
    }
    let started = Instant::now();
    // SAFETY: the title's own function, with the title's arguments.
    unsafe { std::mem::transmute::<*const (), Morton>(f)(this, wide) };
    note(MORTON, 0, started.elapsed());
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed;
    impl ImportResolver for Fixed {
        fn resolve(&self, dll: &str, _: &ImportSymbol) -> Resolution {
            if dll.eq_ignore_ascii_case(BUILDER_DLL) {
                Resolution::Found { address: 0x1234, provenance: Provenance::Title }
            } else {
                Resolution::Missing
            }
        }
    }

    /// Without the switch the title's imports bind as before, whatever their
    /// name; the names we serve are the seven the title imports.
    #[test]
    fn without_the_switch_the_titles_own_binds() {
        let name = |n: &str| ImportSymbol::Name { hint: 0, name: n.into() };
        let interposed = Interpose { inner: &Fixed };
        // (The test process has no VICTORY_RT_NATIVE.)
        assert!(!on());
        assert!(!stats_on());
        assert!(!victory_gpu::structure_sizes_early());
        for n in NAMES {
            assert_eq!(
                interposed.resolve("XBOXBVHBUILDER.DLL", &name(n)),
                Resolution::Found { address: 0x1234, provenance: Provenance::Title }
            );
        }
        assert_eq!(interposed.resolve("other.dll", &name(NAMES[BUILD])), Resolution::Missing);
        assert_eq!(interpose("?CpuValidateResultX@XboxBvhBuilder@@QEAAXPEAUID3D12GraphicsCommandList4@@PEBUD3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC@@@Z", 1), None);
        assert_eq!(interpose(NAMES[COPY], 0), None);
        assert!(interpose(NAMES[COPY], 0x5678).is_some());
        assert_eq!(original(COPY), Some(0x5678 as *const ()));
        ORIGINALS[COPY].store(0, Relaxed);
    }

    /// A description of unknown length is read to the end of its page and no
    /// further, and shown as dwords with their offsets.
    #[test]
    fn a_description_is_read_to_the_end_of_its_page() {
        let page = vec![0u8; 8192];
        let start = page.as_ptr() as usize;
        // The last 8 bytes of a 4 KiB page inside the allocation.
        let edge = ((start + 4095) & !4095) + 4096 - 8;
        assert!(edge + 8 <= start + page.len());
        assert_eq!(peek(edge as *const u8, PEEK).len(), 8);
        assert_eq!(peek(std::ptr::null(), PEEK).len(), 0);
        assert_eq!(dwords(&[1, 0, 0, 0, 0xff, 0xff, 0, 0x80]), "\n    +0x000: 00000001 8000ffff");
    }

    /// A triangle description the way Direct3D lays it out, made here.
    fn triangles_of(index_format: u32, index_count: u32, vertex_count: u32) -> GeometryDesc {
        GeometryDesc {
            kind: 0,
            flags: 1,
            transform: 0,
            index_format,
            vertex_format: 6,
            index_count,
            vertex_count,
            indices: 0x1_0000_0000,
            vertices: 0x2_0000_0000,
            vertex_stride: 12,
        }
    }

    /// The descriptions are read as Direct3D's 56 bytes, in either layout,
    /// bounded; what does not read as Direct3D's counts nothing.
    #[test]
    fn a_geometry_description_is_read_as_direct3ds() {
        let descs = [triangles_of(57, 36, 20), triangles_of(0, 0, 9)];
        assert_eq!(descs[0].triangles(), 12);
        assert_eq!(descs[1].triangles(), 3);
        assert_eq!(descs[0].key(), 6 << 8 | 57);
        let array = Inputs { kind: BOTTOM_LEVEL, flags: 0, count: 2, layout: LAYOUT_ARRAY, descs: descs.as_ptr() as u64 };
        assert_eq!(geometry(&array, 0).map(|d| d.triangles()), Some(12));
        assert_eq!(geometry(&array, 1).map(|d| d.triangles()), Some(3));
        assert!(geometry(&array, 2).is_none());
        // The same through an array of pointers.
        let pointers = [&raw const descs[0] as u64, &raw const descs[1] as u64];
        let by_pointer = Inputs { layout: LAYOUT_POINTERS, descs: pointers.as_ptr() as u64, ..array };
        assert_eq!(geometry(&by_pointer, 1).map(|d| d.triangles()), Some(3));
        assert!(geometry(&by_pointer, 2).is_none());
        // Another layout, a top level and a null address read nothing.
        assert!(geometry(&Inputs { layout: 2, ..array }, 0).is_none());
        assert!(geometry(&Inputs { kind: TOP_LEVEL, ..array }, 0).is_none());
        assert!(geometry(&Inputs { descs: 0, ..array }, 0).is_none());
        // A stride of 0 or a format Direct3D has no number for: not plausible.
        for bad in [GeometryDesc { vertex_stride: 0, ..descs[0] }, GeometryDesc { vertex_format: 99, ..descs[0] }] {
            assert!(!bad.plausible());
            assert_eq!(bad.triangles(), 0);
            assert_eq!(bad.key(), UNREAD_KEY);
        }
        // An index count that is no whole number of triangles is not either.
        assert!(!triangles_of(57, 35, 20).plausible());
        // 16-bit indices named typeless (53), as the title's builds name
        // theirs, with either of the vertex layouts seen beside them; an
        // index format between the known ones is still not read.
        let typeless = triangles_of(53, 36, 20);
        assert!(typeless.plausible());
        assert_eq!((typeless.triangles(), typeless.key()), (12, 6 << 8 | 53));
        let packed = GeometryDesc { vertex_format: 16, vertex_stride: 8, ..typeless };
        assert_eq!((packed.triangles(), packed.key()), (12, 16 << 8 | 53));
        assert_eq!(triangles_of(54, 36, 20).key(), UNREAD_KEY);
        // Boxes: the count is where the transform is.
        let boxes = GeometryDesc { kind: 1, transform: 5, index_format: 0x1000, ..descs[0] };
        assert!(boxes.plausible());
        assert_eq!((boxes.boxes(), boxes.triangles(), boxes.key()), (5, 0, 1 << 24));
    }

    /// A slot named by a build stays through an update of the same structure
    /// in place; a fresh build, or an update into another address, that
    /// names none lets the address's slot go.
    #[test]
    fn an_update_in_place_keeps_its_structures_slot() {
        let inputs = Inputs { kind: BOTTOM_LEVEL, flags: 0x0b, count: 1, layout: LAYOUT_ARRAY, descs: 0 };
        let built = BuildDesc { dest: 0x1000, inputs, source: 0, scratch: 0x9000 };
        let mut slots = std::collections::BTreeMap::new();
        note_slot(&mut slots, &built, Some(0x7000));
        assert_eq!(slots.get(&0x1000), Some(&0x7000));
        // The title's in-place update (0x2b: allow update and compaction, fast
        // build, perform update), naming no slot: the slot is kept.
        let update = BuildDesc { inputs: Inputs { flags: 0x2b, ..inputs }, source: 0x1000, ..built };
        note_slot(&mut slots, &update, None);
        assert_eq!(slots.get(&0x1000), Some(&0x7000));
        // An update from another structure into this address: let go.
        note_slot(&mut slots, &BuildDesc { source: 0x2000, ..update }, None);
        assert_eq!(slots.get(&0x1000), None);
        // A fresh build at the address, naming none: let go too.
        note_slot(&mut slots, &built, Some(0x7000));
        note_slot(&mut slots, &built, None);
        assert_eq!(slots.get(&0x1000), None);
    }

    /// A batch is filed by what its builds are.
    #[test]
    fn a_batch_is_stamped_by_what_it_builds() {
        let seen = |bottom, top, updates| Seen { bottom, top, updates, early: None };
        assert_eq!(seen(3, 0, 0).stamp(), STAMP_BOTTOM);
        assert_eq!(seen(0, 2, 0).stamp(), STAMP_TOP);
        assert_eq!(seen(2, 1, 3).stamp(), STAMP_UPDATE);
        assert_eq!(seen(2, 1, 1).stamp(), STAMP_MIXED);
        assert_eq!(seen(2, 1, 0).stamp(), STAMP_MIXED);
        assert_eq!(seen(0, 0, 0).stamp(), STAMP_MIXED);
    }

    /// The first geometry of each kind says so once; past the most kinds the
    /// rest are counted together; taking the counts keeps the kinds.
    #[test]
    fn description_kinds_are_counted_and_each_first_one_said_once() {
        let mut formats = Formats::new();
        assert!(formats.add(6 << 8 | 57, 10));
        assert!(!formats.add(6 << 8 | 57, 10));
        assert!(formats.add(1 << 24, 4));
        assert!(formats.add(UNREAD_KEY, 2));
        assert_eq!(formats.take(2.0), "v6/i57 x10.0, boxes x2.0, unread x1.0");
        // Zeroed, the keys kept: nothing is said as new again.
        assert_eq!(formats.take(2.0), "none");
        assert!(!formats.add(6 << 8 | 57, 1));
        for k in 0..FORMATS_MOST as u32 - 3 {
            formats.add(100 + k, 1);
        }
        assert_eq!(formats.seen.len(), FORMATS_MOST);
        assert!(!formats.add(999, 7));
        assert_eq!(formats.other, 7);
        assert!(formats.take(1.0).ends_with("other x7.0"));
        assert_eq!(formats.other, 0);
    }
}
