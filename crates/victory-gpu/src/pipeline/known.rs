//! Every pipeline the title has ever created, kept on disk
//! (`VICTORY_PIPELINE_BOOK=1`), and their host pipelines made ahead of a run
//! (`victory warm`), so that the driver's own cache on disk has them before
//! a draw asks for one.
//!
//! The title creates 84,000 pipelines while it loads and draws with some
//! 2,000 of them; which ones is known from earlier runs (`library`), and
//! those are made during loading. One met for the first time (a place never
//! seen, or everything after a change of the translator or of the driver) is
//! compiled when a draw wants it. Making all of them in the running title
//! (`VICTORY_EARLY_ALL=1`) ended it inside the driver's compiler; made here,
//! a compiler that crashes or hangs ends a child process, costs that pipeline
//! alone and is named in `warm-bad.txt`.
//!
//! Two files beside the library, both only ever added to (a torn end is cut
//! off): `known-shaders.bin` (stage, hash, length, container) and
//! `known-pipelines.bin` (length, then the key, the shaders' stages and
//! hashes, and the graphics state). They hold the title's own code: they stay
//! in the cache folder.
//!
//! A compute pipeline is its one container and nothing else, so those the
//! title's files hold are written down ahead by `victory precompile`
//! ([`note_compute`]) under the key the title's own creation gives them, and
//! `warm` makes them on a PC no run has written anything down on yet. That
//! opens the book in a tool, which cuts a torn end off as a run does: not
//! while the game is running.

use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::PCSTR;

use super::Shader;
use super::host::{GraphicsState, HostPipeline};

const SHADERS: &str = "known-shaders.bin";
const PIPELINES: &str = "known-pipelines.bin";
/// Stages by their number in the files.
const STAGES: [&str; 8] =
    ["vertex", "pixel", "domain", "hull", "geometry", "compute", "amplification", "mesh"];

/// `VICTORY_PIPELINE_BOOK=1`: the pipelines the title creates are kept.
fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PIPELINE_BOOK").is_some_and(|v| v == "1"))
}

struct Book {
    dir: PathBuf,
    /// The files are read on the book's own thread; until they are, what the
    /// title creates waits in `waiting`.
    loaded: bool,
    waiting: Vec<Noted>,
    keys: HashSet<[u8; 16]>,
    shaders: HashSet<[u8; 32]>,
    /// Not yet written: shaders, then pipelines.
    new: [Vec<u8>; 2],
    added: usize,
}

struct Noted {
    id: [u8; 16],
    shaders: Vec<Arc<Shader>>,
    state: Option<Vec<u8>>,
}

impl Book {
    fn new(dir: PathBuf) -> Self {
        Book {
            dir,
            loaded: false,
            waiting: Vec::new(),
            keys: HashSet::new(),
            shaders: HashSet::new(),
            new: Default::default(),
            added: 0,
        }
    }

    fn note(&mut self, id: [u8; 16], shaders: &[Arc<Shader>], state: Option<&[u8]>) {
        if !self.loaded {
            self.waiting.push(Noted { id, shaders: shaders.to_vec(), state: state.map(<[u8]>::to_vec) });
            return;
        }
        if shaders.is_empty() || !self.keys.insert(id) {
            return;
        }
        let mut entry = id.to_vec();
        entry.push(shaders.len() as u8);
        for s in shaders {
            let hash = *blake3::hash(&s.container).as_bytes();
            let stage = STAGES.iter().position(|&x| x == s.stage).unwrap_or(0) as u8;
            entry.push(stage);
            entry.extend(hash);
            if self.shaders.insert(hash) {
                let new = &mut self.new[0];
                new.push(stage);
                new.extend(hash);
                new.extend((s.container.len() as u32).to_le_bytes());
                new.extend(&s.container);
            }
        }
        entry.push(u8::from(state.is_some()));
        entry.extend(state.unwrap_or_default());
        self.new[1].extend((entry.len() as u32).to_le_bytes());
        self.new[1].extend(entry);
        self.added += 1;
    }

    /// The files were read: what waited is noted against them.
    fn read(&mut self, keys: HashSet<[u8; 16]>, shaders: HashSet<[u8; 32]>) {
        self.keys.extend(keys);
        self.shaders.extend(shaders);
        self.loaded = true;
        for w in std::mem::take(&mut self.waiting) {
            self.note(w.id, &w.shaders, w.state.as_deref());
        }
    }

    /// What is to be written, and where.
    fn take(&mut self) -> Option<(PathBuf, [Vec<u8>; 2], usize)> {
        (self.added > 0).then(|| (self.dir.clone(), std::mem::take(&mut self.new), std::mem::take(&mut self.added)))
    }
}

static BOOK: OnceLock<Option<&'static Mutex<Book>>> = OnceLock::new();

fn book() -> Option<&'static Mutex<Book>> {
    *BOOK.get_or_init(|| {
        let dir = super::library::folder().filter(|_| on())?;
        let book: &'static Mutex<Book> = Box::leak(Box::new(Mutex::new(Book::new(dir.clone()))));
        let spawned = std::thread::Builder::new().name("victory-known".into()).spawn(move || {
            let (keys, shaders) = read(&dir);
            tracing::info!(pipelines = keys.len(), shaders = shaders.len(), "title pipelines known from earlier runs");
            book.lock().unwrap_or_else(|e| e.into_inner()).read(keys, shaders);
            loop {
                std::thread::sleep(std::time::Duration::from_secs(2));
                flush(book);
            }
        });
        spawned.ok().map(|_| book)
    })
}

/// The keys and shaders in the files in `dir`, each file cut back to its
/// last whole entry so that what is added after it can be read.
fn read(dir: &Path) -> (HashSet<[u8; 16]>, HashSet<[u8; 32]>) {
    let _ = std::fs::create_dir_all(dir);
    let mut keys = HashSet::new();
    let mut shaders = HashSet::new();
    let ends = [
        walk_shaders(dir, |_, hash, _, _| {
            shaders.insert(hash);
        }),
        // (A read that fails truncates nothing: its end is past any length.)
        walk_pipelines(dir, |_, bytes| {
            keys.extend(bytes.first_chunk::<16>().copied());
        })
        .unwrap_or(u64::MAX),
    ];
    for (file, end) in [SHADERS, PIPELINES].iter().zip(ends) {
        let path = dir.join(file);
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > end)
            && let Ok(f) = std::fs::OpenOptions::new().write(true).open(&path)
        {
            let _ = f.set_len(end);
        }
    }
    (keys, shaders)
}

/// The title created a pipeline. The book is read on its own thread, so the
/// first of these does not wait for the files.
pub(super) fn note(key: &str, shaders: &[Arc<Shader>], graphics: Option<&GraphicsState>) {
    let Some(book) = book() else { return };
    if shaders.is_empty() {
        return;
    }
    let mut id = [0u8; 16];
    for (at, b) in id.iter_mut().enumerate() {
        *b = key.get(2 * at..2 * at + 2).and_then(|x| u8::from_str_radix(x, 16).ok()).unwrap_or(0);
    }
    let state = graphics.map(|g| {
        let mut bytes = Vec::new();
        g.put(&mut bytes);
        bytes
    });
    book.lock().unwrap_or_else(|e| e.into_inner()).note(id, shaders, state.as_deref());
}

/// Writes what was noted.
fn flush(book: &Mutex<Book>) {
    // One writer at a time, from taking the notes to their end on disk: the
    // 2 s writer and `write_noted` both come here, each appends to two files,
    // and `write_noted` must not return while the other is still writing.
    static WRITING: Mutex<()> = Mutex::new(());
    let _writing = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let Some((dir, new, added)) = book.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
    for (file, bytes) in [SHADERS, PIPELINES].iter().zip(&new) {
        let written = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(file))
            .and_then(|mut f| f.write_all(bytes));
        if let Err(e) = written {
            tracing::warn!(error = %e, file, "title pipelines not written down");
            return;
        }
    }
    tracing::info!(pipelines = added, "title pipelines written down");
}

/// Writes what was noted now, for a process that ends (or reads the files
/// back) before the 2 s writer comes round: `victory precompile`.
pub fn write_noted() {
    let Some(book) = book() else { return };
    // The files are read on the book's own thread (upstream 853af252), and
    // what is noted before that waits in the book: a tool that ends now
    // waits for the read first, or its notes would end with the process.
    // (Bounded: a read thread that never finishes must not hold it forever.)
    let began = std::time::Instant::now();
    while !book.lock().unwrap_or_else(|e| e.into_inner()).loaded {
        if began.elapsed() > std::time::Duration::from_secs(600) {
            tracing::warn!("title pipelines not written down: the book was not read in 10 minutes");
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    flush(book);
}

/// The shader, the key and whether it is left out on purpose of the compute
/// pipeline the title creates from `container` alone; `None` unless the
/// container holds a compute program. The key is the one the title's own
/// creation gets (`create_compute` hands out one "compute" shader and no
/// graphics state), by the same constructor.
pub(super) fn compute_key(container: &[u8]) -> Option<(Arc<Shader>, String, bool)> {
    use victory_shader::{Container, DxilProgram, FourCC, HwStage, ShaderKind};
    // the programs found as a translation finds them (pipeline.rs's `translate`)
    let c = Container::parse(container).ok()?;
    let part = c.native_part()?;
    // A DXIL part names its kind in its program's head: an amplification
    // program runs as a compute program on the console's hardware too, and
    // is no compute pipeline. (An ACCC part or one from pieces has no head.)
    if part.fourcc == FourCC::DXIL
        && let Ok(program) = DxilProgram::parse(part.data)
        && program.kind != ShaderKind::Compute
    {
        return None;
    }
    let programs = victory_shader::native_programs(part.data).ok()?;
    // compute programs only, and at least one
    if programs.is_empty() || programs.iter().any(|p| p.stage != HwStage::Cs) {
        return None;
    }
    // kept by no table: the caller lets the container go once it is written down
    let shader = super::shader_alone("compute", container);
    let pending = super::make::Pending::new(vec![shader.clone()], None);
    let left_out = pending.left_out().is_some();
    Some((shader, pending.key().to_owned(), left_out))
}

/// Writes down the compute pipeline of `container` ahead of a run, as the
/// title's creation of it would ([`note`]); its key, for the pipelines to
/// make, unless it is left out on purpose (named in `VICTORY_LEAVE_OUT`, the
/// ray-tracing resolves without the structure builder, ...): that one is
/// written down as a run writes it, and never asked for, as a run never
/// makes it. `None` too without a book (`VICTORY_PIPELINE_BOOK=1` and the
/// cache folder), and for a container without a compute program.
pub fn note_compute(container: &[u8]) -> Option<String> {
    // no book: nothing is written down, and no container is read for it
    book()?;
    let (shader, key, left_out) = compute_key(container)?;
    note(&key, std::slice::from_ref(&shader), None);
    (!left_out).then_some(key)
}

/// Calls `f` with each container's stage, hash, place and length; where the
/// last whole one ends.
fn walk_shaders(dir: &Path, mut f: impl FnMut(u8, [u8; 32], u64, u32)) -> u64 {
    let Ok(file) = std::fs::File::open(dir.join(SHADERS)) else { return 0 };
    let len = file.metadata().map_or(0, |m| m.len());
    let mut file = std::io::BufReader::new(file);
    let mut at = 0;
    let mut head = [0u8; 37];
    while file.read_exact(&mut head).is_ok() {
        let size = u32::from_le_bytes([head[33], head[34], head[35], head[36]]);
        if at + 37 + u64::from(size) > len || file.seek_relative(i64::from(size)).is_err() {
            break;
        }
        let mut hash = [0; 32];
        hash.copy_from_slice(&head[1..33]);
        f(head[0], hash, at + 37, size);
        at += 37 + u64::from(size);
    }
    at
}

/// How much of each kept container is read to find its HASH part, which lies
/// after the small parts that precede it (a few KiB at most). A container
/// whose HASH part lies beyond it simply has no entry.
const PREFIX: usize = 8192;

/// The program names the layer leaves out by name (`make::left_out`), which a
/// container made from pieces does not carry as text. The index notes which
/// programs hold one, so such a pipeline is still named. In every container
/// of the book that has one, the name lies well inside `PREFIX`.
pub(super) const NAMES: [&[u8]; 2] = [b"CS_RaytracingResolve", b"CS_ScreenProbes_ActivateRays"];

/// What the index knows of one program of the title's own containers.
#[derive(Default)]
struct Known {
    /// The logged hashes (first 16 hex digits of the blake3) of the containers that hold it.
    /// Several containers can hold one program (variants of it share the hash), hence the list.
    stock: Vec<String>,
    /// Bit n is set when a container of it carries `NAMES[n]`.
    named: u8,
}

/// The title's own program hash of each kept container, with what is known
/// of it. The book is on disk and only a prefix of each kept container is
/// read, once; nothing is kept but the 16-byte keys, the logged hashes and the
/// name bits. The second number is how many containers gave no program (no
/// HASH part inside the prefix), which would otherwise be a silent hole.
fn index(dir: &Path) -> (HashMap<victory_shader::pieces::ProgramHash, Known>, usize) {
    use std::os::windows::fs::FileExt;
    let mut places = Vec::new();
    walk_shaders(dir, |_, hash, at, len| places.push((hash, at, len)));
    let mut map: HashMap<victory_shader::pieces::ProgramHash, Known> = HashMap::new();
    let mut skipped = 0;
    let Ok(file) = std::fs::File::open(dir.join(SHADERS)) else { return (map, skipped) };
    let mut buf = vec![0u8; PREFIX];
    for (hash, at, len) in places {
        let want = (len as usize).min(PREFIX);
        let Ok(n) = file.seek_read(&mut buf[..want], at) else { continue };
        // containers made from pieces and anything without a HASH part have
        // no program to give and are left out
        let Some(program) = victory_shader::pieces::program_of_stock(&buf[..n]) else {
            skipped += 1;
            continue;
        };
        let known = map.entry(program).or_default();
        known.stock.push(blake3::Hash::from_bytes(hash).to_hex()[..16].to_owned());
        for (bit, name) in NAMES.iter().enumerate() {
            if buf[..n].windows(name.len()).any(|w| w == *name) {
                known.named |= 1 << bit;
            }
        }
    }
    (map, skipped)
}

/// The index of the book in the cache folder, built once. It does not depend
/// on `VICTORY_PIPELINE_BOOK`, which only controls writing.
fn programs() -> &'static HashMap<victory_shader::pieces::ProgramHash, Known> {
    static PROGRAMS: OnceLock<HashMap<victory_shader::pieces::ProgramHash, Known>> = OnceLock::new();
    PROGRAMS.get_or_init(|| {
        // no cache folder configured gives an empty map
        let began = std::time::Instant::now();
        let (map, skipped) = super::library::folder().map(|dir| index(&dir)).unwrap_or_default();
        // a digest held by several containers matches every list that names one of them, so the
        // count shows how far a match by program reaches past a match by hash
        let shared = map.values().filter(|k| k.stock.len() > 1).count();
        tracing::info!(
            programs = map.len(),
            shared,
            skipped,
            ms = began.elapsed().as_secs_f64() * 1e3,
            "programs of the title's containers known from earlier runs, which the stock hash lists match pipelines from pieces by (VICTORY_PIPELINE_PIECES=1); shared: digests of several containers; skipped: containers with no HASH part inside the prefix"
        );
        map
    })
}

/// Builds the index on a worker from startup so the title's threads do not
/// wait for it; a caller that asks before it is done waits on the `OnceLock`
/// inside `programs`, which is correct and rare (the wait is logged).
pub(super) fn prime() {
    let _ = std::thread::Builder::new().name("victory-programs".into()).spawn(|| {
        programs();
    });
}

/// `programs()`, logging how long the caller waited when the worker was not
/// done yet, since the title's thread may be the one asking.
fn programs_waited() -> &'static HashMap<victory_shader::pieces::ProgramHash, Known> {
    let began = std::time::Instant::now();
    let map = programs();
    let waited = began.elapsed();
    if waited.as_millis() >= 5 {
        tracing::info!(ms = waited.as_secs_f64() * 1e3, "a pipeline from pieces waited for the index of the book");
    }
    map
}

/// The logged hashes of the title's containers kept by earlier runs that hold
/// `program`. Empty when the book has none, in which case a pipeline from
/// pieces is matched by nothing and behaves as it did before.
pub(super) fn stock_hashes(program: &victory_shader::pieces::ProgramHash) -> Vec<String> {
    programs_waited().get(program).map(|k| k.stock.clone()).unwrap_or_default()
}

/// Whether a title container of `program` carries the name `name` (one of
/// `NAMES`).
pub(super) fn program_named(program: &victory_shader::pieces::ProgramHash, name: &[u8]) -> bool {
    let Some(bit) = NAMES.iter().position(|n| *n == name) else { return false };
    programs_waited().get(program).is_some_and(|k| k.named >> bit & 1 != 0)
}

/// Calls `f` with each pipeline's number and entry; where the last whole one
/// ends.
fn walk_pipelines(dir: &Path, f: impl FnMut(usize, &[u8])) -> io::Result<u64> {
    let file = match std::fs::File::open(dir.join(PIPELINES)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        other => other?,
    };
    let len = file.metadata()?.len();
    // Snapshot the length: writers may append while warm workers scan.
    scan_records(BufReader::with_capacity(64 << 10, file.take(len)), len, f)
}

fn scan_records(mut reader: impl BufRead, len: u64, mut f: impl FnMut(usize, &[u8])) -> io::Result<u64> {
    let mut entry = Vec::new();
    let (mut at, mut n) = (0, 0);
    while len - at >= 4 {
        let mut head = [0; 4];
        reader.read_exact(&mut head)?;
        let size = u32::from_le_bytes(head);
        if u64::from(size) > len - at - 4 {
            break; // Torn tail: never allocate from an unchecked length.
        }
        let size = size as usize;
        if let Some(bytes) = reader.fill_buf()?.get(..size) {
            f(n, bytes);
            reader.consume(size);
        } else {
            // Only a record crossing a read boundary needs scratch space.
            entry.resize(size, 0);
            reader.read_exact(&mut entry)?;
            f(n, &entry);
        }
        at += 4 + size as u64;
        n += 1;
    }
    Ok(at)
}

/// How many pipelines are known in `dir`.
pub fn count(dir: &Path) -> usize {
    let mut n = 0;
    if walk_pipelines(dir, |_, _| n += 1).is_err() { return 0 }
    n
}

/// The key of each pipeline known in `dir`, as the early list has it.
pub fn keys(dir: &Path) -> Vec<String> {
    let mut all = Vec::new();
    if walk_pipelines(dir, |_, e| {
        all.push(e.get(..16).unwrap_or_default().iter().map(|b| format!("{b:02x}")).collect());
    }).is_err() { all.clear() }
    all
}

/// The containers of the book in `dir`, to be read from any thread by a tool
/// that runs while no game does (`victory precompile`). Only read: a torn end
/// is left as it is (the next run's `book` cuts it off).
pub struct Kept {
    file: std::fs::File,
    /// The container's BLAKE3 (as `note` writes it), its place in the file
    /// and its length, for each whole record.
    pub places: Vec<([u8; 32], u64, u32)>,
}

/// The book's containers in `dir`; `None` when there is no book.
pub fn kept(dir: &Path) -> Option<Kept> {
    let file = std::fs::File::open(dir.join(SHADERS)).ok()?;
    let mut places = Vec::new();
    walk_shaders(dir, |_, hash, at, len| places.push((hash, at, len)));
    Some(Kept { file, places })
}

impl Kept {
    /// The bytes of container `n` of `places`; `None` past the end, or when
    /// the file gives fewer bytes than the record says.
    pub fn read(&self, n: usize) -> Option<Vec<u8>> {
        use std::os::windows::fs::FileExt;
        let &(_, at, len) = self.places.get(n)?;
        let mut buf = vec![0u8; len as usize];
        let mut got = 0;
        // (`seek_read` does not move a shared position: threads read side by side.)
        while got < buf.len() {
            match self.file.seek_read(&mut buf[got..], at + got as u64) {
                Ok(0) | Err(_) => return None,
                Ok(n) => got += n,
            }
        }
        Some(buf)
    }
}

/// What a driver's cached pipelines depend on besides the title's: the
/// translator with its settings, and the driver.
pub fn fingerprint() -> String {
    let mut h = blake3::Hasher::new();
    h.update(&crate::shader_cache::translation());
    if let Some(host) = crate::host::host() {
        h.update(&host.driver().to_le_bytes());
    }
    h.update(&super::samplers::order());
    // The two switches that decide the form of a pipeline's root signature
    // (pipeline/host.rs reads both): a driver's pipeline made under one form
    // is no pipeline of the other. PLAY.cmd always sets the sampler table and
    // a program started with a double click does not, so a done list written
    // under one skipped the other's pipelines for good. Name and value, unset
    // as nothing: the done lists of earlier fingerprints start again once.
    for name in ["VICTORY_PIPELINE_SAMPLER_TABLE", "VICTORY_ROOT_SRV_DIRECT"] {
        h.update(name.as_bytes());
        h.update(b"=");
        if let Some(value) = std::env::var_os(name) {
            h.update(value.as_encoded_bytes());
        }
        h.update(b"\n");
    }
    h.finalize().to_hex()[..16].to_owned()
}

/// The translations of earlier runs are in `dir` (the pipeline library is
/// not used: what is made here is the driver's to keep).
pub fn use_translations(dir: PathBuf) {
    crate::shader_cache::use_shader_cache(dir);
}

/// The translations and the host pipeline library of a run are in the cache
/// folder `shaders`'s neighbours: what [`make`] makes from now on is stored in
/// that library (`victory preload`), which the runs load at their start.
pub fn use_library(shaders: PathBuf) {
    super::library::use_pipeline_cache(shaders.with_file_name("pipelines"));
    crate::shader_cache::use_shader_cache(shaders);
}

/// Writes the library [`use_library`] filled.
pub fn keep_library() {
    super::library::save(true);
}

/// Makes the host pipelines of those of `which` (numbers in the file) and
/// lets each go again: the driver's cache on disk keeps them. `each` is told
/// the number before, and what came of it after: milliseconds and whether
/// there is one. Told the number before, it says whether to go on: `false`
/// ends the call there, with that pipeline not begun (a stop); what it says
/// after a pipeline is not looked at.
pub fn make(dir: &Path, which: &[usize], mut each: impl FnMut(usize, Option<(f64, bool)>) -> bool) {
    let mut places = HashMap::new();
    walk_shaders(dir, |stage, hash, at, len| {
        places.insert(hash, (stage, at, len));
    });
    let Ok(mut file) = std::fs::File::open(dir.join(SHADERS)) else { return };
    let wanted: HashSet<usize> = which.iter().copied().collect();
    let mut entries = HashMap::new();
    if walk_pipelines(dir, |n, bytes| {
        if wanted.contains(&n) {
            entries.insert(n, bytes.to_vec());
        }
    }).is_err() { return }
    let mut read = |hash: &[u8; 32]| {
        let &(_, at, len) = places.get(hash)?;
        let mut bytes = vec![0; len as usize];
        file.seek(SeekFrom::Start(at)).ok()?;
        file.read_exact(&mut bytes).ok()?;
        Some(bytes)
    };
    for n in which {
        let Some(entry) = entries.get(n) else { continue };
        // a stop is taken between pipelines, never inside the compiler
        if !each(*n, None) {
            return;
        }
        let began = std::time::Instant::now();
        let made = parse(entry, &mut read)
            .and_then(|(shaders, g)| HostPipeline::new(&shaders, g.as_deref()))
            .is_some();
        // (what it says here is not asked: the pipeline is made)
        let _ = each(*n, Some((began.elapsed().as_secs_f64() * 1e3, made)));
    }
}

/// The shaders and graphics states of the pipelines known in `dir` whose keys
/// `wanted` holds (as the early list writes them), in the file's order.
#[allow(clippy::type_complexity)]
pub(super) fn recipes(dir: &Path, wanted: &HashSet<String>) -> Vec<(Vec<Arc<Shader>>, Option<Box<GraphicsState>>)> {
    let mut places = HashMap::new();
    walk_shaders(dir, |stage, hash, at, len| {
        places.insert(hash, (stage, at, len));
    });
    let Ok(mut file) = std::fs::File::open(dir.join(SHADERS)) else { return Vec::new() };
    let mut entries = Vec::new();
    // (A failed read leaves the entries read before it.)
    let _ = walk_pipelines(dir, |_, bytes| {
        let key: String = bytes.get(..16).unwrap_or_default().iter().map(|b| format!("{b:02x}")).collect();
        if wanted.contains(&key) {
            entries.push(bytes.to_vec());
        }
    });
    let mut read = |hash: &[u8; 32]| {
        let &(_, at, len) = places.get(hash)?;
        let mut bytes = vec![0; len as usize];
        file.seek(SeekFrom::Start(at)).ok()?;
        file.read_exact(&mut bytes).ok()?;
        Some(bytes)
    };
    entries.iter().filter_map(|entry| parse(entry, &mut read)).collect()
}

#[allow(clippy::type_complexity)]
fn parse(
    entry: &[u8],
    read: &mut impl FnMut(&[u8; 32]) -> Option<Vec<u8>>,
) -> Option<(Vec<Arc<Shader>>, Option<Box<GraphicsState>>)> {
    let mut rest = entry.get(16..)?;
    let (&count, after) = rest.split_first()?;
    rest = after;
    let mut shaders = Vec::new();
    for _ in 0..count {
        let (head, after) = rest.split_first_chunk::<33>()?;
        rest = after;
        let mut hash = [0; 32];
        hash.copy_from_slice(&head[1..]);
        shaders.push(super::shader(STAGES.get(usize::from(head[0]))?, &read(&hash)?));
    }
    let (&graphics, rest) = rest.split_first()?;
    let g = match graphics {
        0 => None,
        _ => Some(Box::new(GraphicsState::get(rest)?)),
    };
    Some((shaders, g))
}

/// Calls `$f` with each number of a graphics state but its input elements',
/// as a place of 32 bits, in one order.
macro_rules! numbers {
    ($g:expr, $f:ident) => {{
        $f!($g.blend.AlphaToCoverageEnable.0);
        $f!($g.blend.IndependentBlendEnable.0);
        for t in &mut $g.blend.RenderTarget {
            $f!(t.BlendEnable.0);
            $f!(t.LogicOpEnable.0);
            $f!(t.SrcBlend.0);
            $f!(t.DestBlend.0);
            $f!(t.BlendOp.0);
            $f!(t.SrcBlendAlpha.0);
            $f!(t.DestBlendAlpha.0);
            $f!(t.BlendOpAlpha.0);
            $f!(t.LogicOp.0);
            $f!(t.RenderTargetWriteMask);
        }
        $f!($g.sample_mask);
        $f!($g.rasterizer.FillMode.0);
        $f!($g.rasterizer.CullMode.0);
        $f!($g.rasterizer.FrontCounterClockwise.0);
        $f!($g.rasterizer.DepthBias);
        $f!($g.rasterizer.DepthClipEnable.0);
        $f!($g.rasterizer.MultisampleEnable.0);
        $f!($g.rasterizer.AntialiasedLineEnable.0);
        $f!($g.rasterizer.ForcedSampleCount);
        $f!($g.rasterizer.ConservativeRaster.0);
        $f!($g.depth.DepthEnable.0);
        $f!($g.depth.DepthWriteMask.0);
        $f!($g.depth.DepthFunc.0);
        $f!($g.depth.StencilEnable.0);
        $f!($g.depth.StencilReadMask);
        $f!($g.depth.StencilWriteMask);
        for face in [&mut $g.depth.FrontFace, &mut $g.depth.BackFace] {
            $f!(face.StencilFailOp.0);
            $f!(face.StencilDepthFailOp.0);
            $f!(face.StencilPassOp.0);
            $f!(face.StencilFunc.0);
        }
        $f!($g.strip_cut.0);
        $f!($g.topology.0);
        $f!($g.targets.NumRenderTargets);
        for format in &mut $g.targets.RTFormats {
            $f!(format.0);
        }
        $f!($g.depth_format.0);
        $f!($g.samples.Count);
        $f!($g.samples.Quality);
    }};
}

impl GraphicsState {
    /// The state as bytes.
    fn put(&self, out: &mut Vec<u8>) {
        out.push(u8::from(self.depth_bounds));
        for f in [self.rasterizer.DepthBiasClamp, self.rasterizer.SlopeScaledDepthBias] {
            out.extend(f.to_le_bytes());
        }
        let mut plain = GraphicsState {
            blend: self.blend,
            sample_mask: self.sample_mask,
            rasterizer: self.rasterizer,
            depth: self.depth,
            strip_cut: self.strip_cut,
            topology: self.topology,
            targets: self.targets,
            depth_format: self.depth_format,
            samples: self.samples,
            ..Default::default()
        };
        macro_rules! write {
            ($x:expr) => {
                out.extend(($x as u32).to_le_bytes())
            };
        }
        numbers!(plain, write);
        out.push(self.inputs.len() as u8);
        for (e, name) in self.inputs.iter().zip(&self.names) {
            let name = name.as_bytes();
            out.push(name.len() as u8);
            out.extend(name);
            for v in [
                e.SemanticIndex,
                e.Format.0 as u32,
                e.InputSlot,
                e.AlignedByteOffset,
                e.InputSlotClass.0 as u32,
                e.InstanceDataStepRate,
            ] {
                out.extend(v.to_le_bytes());
            }
        }
    }

    fn get(bytes: &[u8]) -> Option<GraphicsState> {
        let mut g = GraphicsState::default();
        let (&bounds, mut rest) = bytes.split_first()?;
        g.depth_bounds = bounds != 0;
        let mut next = || {
            let (head, after) = rest.split_first_chunk::<4>()?;
            rest = after;
            Some(u32::from_le_bytes(*head))
        };
        g.rasterizer.DepthBiasClamp = f32::from_bits(next()?);
        g.rasterizer.SlopeScaledDepthBias = f32::from_bits(next()?);
        macro_rules! read {
            ($x:expr) => {
                $x = next()? as _
            };
        }
        numbers!(g, read);
        let (&count, mut rest) = rest.split_first()?;
        let mut elements = Vec::new();
        for _ in 0..count {
            let (&len, after) = rest.split_first()?;
            let (name, after) = after.split_at_checked(usize::from(len))?;
            let (numbers, after) = after.split_first_chunk::<24>()?;
            rest = after;
            let mut v = [0u32; 6];
            for (v, b) in v.iter_mut().zip(numbers.chunks_exact(4)) {
                *v = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            }
            elements.push((CString::new(name).ok()?, v));
        }
        g.names = elements.iter().map(|e| e.0.clone()).collect();
        g.inputs = g
            .names
            .iter()
            .zip(&elements)
            .map(|(name, (_, v))| D3D12_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(name.as_ptr().cast()),
                SemanticIndex: v[0],
                Format: DXGI_FORMAT(v[1] as i32),
                InputSlot: v[2],
                AlignedByteOffset: v[3],
                InputSlotClass: D3D12_INPUT_CLASSIFICATION(v[4] as i32),
                InstanceDataStepRate: v[5],
            })
            .collect();
        Some(g)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_comes_back_as_it_was() {
        let mut g = GraphicsState { sample_mask: 7, depth_bounds: true, ..Default::default() };
        g.rasterizer.DepthBias = -3;
        g.rasterizer.SlopeScaledDepthBias = 1.25;
        g.blend.RenderTarget[3].RenderTargetWriteMask = 5;
        g.depth.StencilReadMask = 9;
        g.targets.NumRenderTargets = 2;
        g.targets.RTFormats[1] = DXGI_FORMAT_R8_UNORM;
        g.depth_format = DXGI_FORMAT_D32_FLOAT;
        g.names = vec![CString::new("POSITION").unwrap(), CString::new("T").unwrap()];
        g.inputs = g
            .names
            .iter()
            .enumerate()
            .map(|(n, name)| D3D12_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(name.as_ptr().cast()),
                SemanticIndex: n as u32,
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 2,
                AlignedByteOffset: D3D12_APPEND_ALIGNED_ELEMENT,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_INSTANCE_DATA,
                InstanceDataStepRate: 4,
            })
            .collect();
        let mut bytes = Vec::new();
        g.put(&mut bytes);
        let back = GraphicsState::get(&bytes).expect("whole");
        assert_eq!(back.describe(), g.describe());
        assert!(GraphicsState::get(&bytes[..bytes.len() - 1]).is_none());
        assert!(GraphicsState::get(&bytes[..9]).is_none());
    }

    /// A container laid out like the title's own: header, one part (HASH: a
    /// dword of flags, then the digest), and `extra` bytes after the part that
    /// stand for a variant of the same program.
    fn stock_with(digest: [u8; 16], extra: &[u8]) -> Vec<u8> {
        let total = 0x24 + 8 + 20 + extra.len() as u32;
        let mut c = b"DXBC".to_vec();
        c.extend([0u8; 16]);
        c.extend(1u32.to_le_bytes());
        c.extend(total.to_le_bytes());
        c.extend(1u32.to_le_bytes());
        c.extend(0x24u32.to_le_bytes());
        c.extend(b"HASH");
        c.extend(20u32.to_le_bytes());
        c.extend(0u32.to_le_bytes());
        c.extend(digest);
        c.extend(extra);
        c
    }

    fn stock(digest: [u8; 16]) -> Vec<u8> {
        stock_with(digest, &[])
    }

    /// One record of the shader book: stage, blake3, length, container.
    fn record(stage: u8, container: &[u8]) -> Vec<u8> {
        let mut r = vec![stage];
        r.extend(blake3::hash(container).as_bytes());
        r.extend((container.len() as u32).to_le_bytes());
        r.extend(container);
        r
    }

    fn logged(container: &[u8]) -> String {
        blake3::hash(container).to_hex()[..16].to_owned()
    }

    // programs() and stock_hashes() are not tested: they read the process-wide
    // cache folder, which a test must not touch.
    #[test]
    fn the_book_gives_the_stock_hashes_of_a_program() {
        let dir = std::env::temp_dir().join(format!("victory-programs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (d, e) = ([0x11u8; 16], [0x22u8; 16]);
        let (one, two) = (stock(d), stock(e));
        let made = b"VPCS filler".to_vec();
        let variant = stock_with(d, &[7, 7, 7, 7]);
        let mut book = Vec::new();
        for c in [&one, &two, &made, &variant] {
            book.extend(record(5, c));
        }
        // a torn tail
        book.extend_from_slice(&record(5, &one)[..20]);
        std::fs::write(dir.join(SHADERS), &book).unwrap();
        let (map, skipped) = index(&dir);
        assert_eq!(map.len(), 2);
        // the one container with no HASH part (the one made from pieces)
        assert_eq!(skipped, 1);
        assert_eq!(map[&d].stock, [logged(&one), logged(&variant)]);
        assert_eq!(map[&e].stock, [logged(&two)]);
        assert_eq!(map[&d].named, 0);
        assert!(index(&dir.join("missing")).0.is_empty());
        // a container that carries a name from `NAMES` marks its program with that name only
        let named = stock_with([0x33; 16], b"..CS_ScreenProbes_ActivateRays\0");
        std::fs::write(dir.join(SHADERS), record(5, &named)).unwrap();
        let (map, _) = index(&dir);
        assert_eq!(map[&[0x33; 16]].named, 0b10);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn streamed_records_match_whole_records_at_every_truncation() {
        let records: [&[u8]; 5] = [b"", b"abc", &[42; 173], b"", b"last"];
        let full: Vec<u8> = records.iter().flat_map(|r| {
            (r.len() as u32).to_le_bytes().into_iter().chain(r.iter().copied())
        }).chain(u32::MAX.to_le_bytes()).collect();
        for cap in [1, 4, 17, 256] {
            for len in 0..=full.len() {
                let mut end = 0;
                let want = records.iter().take_while(|r| {
                    if end + 4 + r.len() > len { return false }
                    end += 4 + r.len(); true
                }).count();
                let mut count = 0;
                let actual = scan_records(BufReader::with_capacity(cap, &full[..len]), len as u64, |i, row| {
                    assert_eq!(i, count);
                    assert_eq!(row, records[i]);
                    count += 1;
                }).unwrap();
                assert_eq!((actual, count), (end as u64, want));
            }
        }
        // A short read of a length-validated record is an I/O error, not a
        // torn-tail offset that book() is allowed to truncate the file to.
        assert!(scan_records(BufReader::new(&full[..7]), 17, |_, _| ()).is_err());
    }

    #[test]
    fn a_torn_end_is_not_read() {
        let dir = std::env::temp_dir().join(format!("victory-known-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut bytes = Vec::new();
        for n in 0..3u8 {
            bytes.extend(20u32.to_le_bytes());
            bytes.extend([n; 20]);
        }
        std::fs::write(dir.join(PIPELINES), &bytes[..bytes.len() - 5]).unwrap();
        assert_eq!(count(&dir), 2);
        assert_eq!(keys(&dir)[1], "01".repeat(16));
        assert_eq!(walk_pipelines(&dir, |_, _| ()).unwrap(), 48);
        let mut shader = vec![5u8];
        shader.extend([9; 32]);
        shader.extend(4u32.to_le_bytes());
        shader.extend([1, 2, 3, 4]);
        let one = shader.len() as u64;
        shader.extend_from_slice(&shader.clone()[..20]);
        std::fs::write(dir.join(SHADERS), &shader).unwrap();
        let mut seen = Vec::new();
        assert_eq!(walk_shaders(&dir, |stage, hash, at, len| seen.push((stage, hash[0], at, len))), one);
        assert_eq!(seen, [(5, 9, 37, 4)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What a precompile reads of the book: each whole record, by its hash,
    /// from several threads at once; the torn end is not offered.
    #[test]
    fn the_kept_containers_read_back() {
        let dir = std::env::temp_dir().join(format!("victory-kept-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(kept(&dir.join("missing")).is_none());
        let (one, two) = (stock([0x44; 16]), stock_with([0x55; 16], b"a variant"));
        let mut bytes = [record(0, &one), record(1, &two)].concat();
        bytes.extend_from_slice(&record(5, &one)[..30]);
        std::fs::write(dir.join(SHADERS), &bytes).unwrap();
        let book = kept(&dir).unwrap();
        assert_eq!(book.places.len(), 2);
        assert_eq!(book.places[1].0, *blake3::hash(&two).as_bytes());
        std::thread::scope(|s| {
            let a = s.spawn(|| book.read(0));
            let b = s.spawn(|| book.read(1));
            assert_eq!(a.join().unwrap().as_deref(), Some(one.as_slice()));
            assert_eq!(b.join().unwrap().as_deref(), Some(two.as_slice()));
        });
        assert!(book.read(2).is_none());
        drop(book);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("victory-known-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn what_waited_is_noted_against_the_files() {
        let dir = scratch("waited");
        let a = super::super::shader("pixel", b"known test a");
        let b = super::super::shader("pixel", b"known test b");
        let mut book = Book::new(dir.clone());
        book.note([1; 16], std::slice::from_ref(&a), None);
        book.note([2; 16], &[a.clone(), b.clone()], Some(&[7, 8]));
        book.note([2; 16], &[a.clone(), b.clone()], Some(&[7, 8]));
        book.note([3; 16], &[], None);
        assert!(book.take().is_none());
        let mut shader = vec![1u8];
        shader.extend(blake3::hash(&a.container).as_bytes());
        shader.extend((a.container.len() as u32).to_le_bytes());
        shader.extend(&a.container);
        std::fs::write(dir.join(SHADERS), &shader).unwrap();
        let mut entry = 17u32.to_le_bytes().to_vec();
        entry.extend([1; 16]);
        entry.push(0);
        std::fs::write(dir.join(PIPELINES), &entry).unwrap();
        let (keys, shaders) = read(&dir);
        book.read(keys, shaders);
        assert!(book.waiting.is_empty());
        let (_, new, added) = book.take().expect("one new pipeline");
        assert_eq!(added, 1);
        assert_eq!(new[0].len(), 37 + b.container.len());
        assert_eq!(&new[0][1..33], blake3::hash(&b.container).as_bytes());
        assert_eq!(&new[1][4..20], &[2; 16]);
        assert_eq!(&new[1][new[1].len() - 3..], &[1, 7, 8]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_torn_end_is_cut_before_anything_is_added() {
        let dir = scratch("cut");
        let mut bytes = Vec::new();
        for n in 0..2u8 {
            bytes.extend(20u32.to_le_bytes());
            bytes.extend([n; 20]);
        }
        std::fs::write(dir.join(PIPELINES), &bytes[..bytes.len() - 5]).unwrap();
        let c = super::super::shader("pixel", b"known test c");
        let mut book = Book::new(dir.clone());
        book.note([9; 16], &[c], None);
        let (known, shaders) = read(&dir);
        book.read(known, shaders);
        flush(&Mutex::new(book));
        assert_eq!(count(&dir), 2);
        assert_eq!(keys(&dir)[1], "09".repeat(16));
        assert_eq!(walk_shaders(&dir, |_, _, _, _| ()), 37 + 12);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
