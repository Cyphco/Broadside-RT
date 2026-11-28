//! Translated shaders kept on disk (decision 0003): under the configured
//! cache folder, keyed by the container's content and by the translator
//! (the BLAKE3 of its sources) and its settings, so a changed translator
//! never serves an old translation. Entries go through
//! `victory-pipeline`'s content-addressed cache, which writes them
//! atomically; an entry that does not read back is translated again.
//!
//! The entry is our own encoding of [`HostShader`]: a field added to it
//! must be added to `encode` and `decode` too (entries of older builds
//! are ignored anyway).

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use victory_pipeline::{Cache, CacheKey, Converter};
use victory_shader::emit::{HostShader, RayTracing, StaticSampler, UserData};
use victory_shader::resource::RootIndexedView;
use victory_shader::{HwStage, RootType};

static CACHE: OnceLock<Cache> = OnceLock::new();
static HITS: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);

/// Keeps translated shaders in `dir` from now on.
pub fn use_shader_cache(dir: PathBuf) {
    #[cfg(windows)]
    crate::pipeline::samplers::use_folder(dir.with_file_name("pipelines"));
    match Cache::open(dir) {
        Ok(cache) => {
            let _ = CACHE.set(cache);
        }
        Err(e) => tracing::warn!(error = %e, "no shader cache"),
    }
}

/// Shaders found in the cache and translated since the start.
pub(crate) fn counts() -> (u64, u64) {
    (HITS.load(Ordering::Relaxed), MISSES.load(Ordering::Relaxed))
}

/// The translator's switches whose values are part of the key ([`build`]),
/// in the order they go into it: a name added, removed or moved here names
/// every entry anew, so new ones go at the end.
const KEYED: [&str; 19] = [
    "VICTORY_WAVE_WIDE",
    "VICTORY_WAVE_DEEP_SKIPS",
    "VICTORY_WAVE_OWN_BITS",
    "VICTORY_WAVE_LOCAL",
    "VICTORY_F16_NEAREST",
    "VICTORY_FILTER_3D",
    "VICTORY_HELPER_OWN",
    "VICTORY_FIRSTLANE_OWN",
    "VICTORY_FIRST_HALF",
    "VICTORY_STRICT_JOINS",
    "VICTORY_MESH_OUTPUT_STRICT",
    "VICTORY_BVH_FENCES",
    "VICTORY_BVH_BOUNDS",
    "VICTORY_THREAD_TICKET",
    "VICTORY_LDS_LOOP_ATOMICS",
    "VICTORY_LDS_BOUNDS",
    // Three the translator reads that were not here, so a run with one set
    // was served what a run without it had cached, and refused the pieces
    // that run had listed (`pieces-untranslated.bin` is keyed here too):
    // whether a program made from pieces gets the resource heap's base as a
    // root parameter (`native/pieces.rs`, `heap_views_on`),
    "VICTORY_HEAP_VIEW",
    // which compute programs get their loops' branches taken by each host
    // wave together (`emit/mod.rs`, `loops_wave`),
    "VICTORY_LOOPS_WAVE",
    // and whether the first thread sets up a group's shared memory
    // (`emit/lower.rs`, `first_thread_init`). In this order, the one the
    // key had when they were first added, so those entries keep their names.
    "VICTORY_LDS_FIRST_INIT",
];

/// What identifies a translation beside its container: the translator
/// (the BLAKE3 of its sources, `build.rs`), the settings it runs with, and
/// what it was told of the host. Not our executable: a rebuild of anything
/// else used to translate every shader again.
fn build() -> [u8; 32] {
    // The view heap's null slot differs by host GPU: a translation cached
    // without the clamp must not be served (`host_settings` below).
    crate::descriptor::host::probe_view_limit();
    static FIXED: OnceLock<Vec<u8>> = OnceLock::new();
    let fixed = FIXED.get_or_init(|| {
        let limit = victory_shader::emit::loop_limit();
        if limit != victory_shader::emit::DEFAULT_LOOP_LIMIT {
            tracing::warn!(
                limit,
                "VICTORY_SHADER_LOOP_LIMIT: translated loops stop sooner"
            );
        }
        let mut bytes = env!("VICTORY_TRANSLATOR").as_bytes().to_vec();
        bytes.extend_from_slice(&limit.to_le_bytes());
        // Which group barriers wait is part of the translation too.
        bytes.push(victory_shader::emit::group_sync());
        // So are the switches that pick the form of a wave64 program:
        // without them here a run with `VICTORY_WAVE_WIDE=0` was
        // served the translations an earlier run of the same
        // executable had cached with the switch unset. The same holds for
        // every other switch that changes what is emitted ([`KEYED`]).
        for name in KEYED {
            bytes.extend_from_slice(name.as_bytes());
            bytes.push(b'=');
            if let Some(value) = std::env::var_os(name) {
                bytes.extend_from_slice(value.as_encoded_bytes());
            }
            bytes.push(0);
        }
        // So is whether pixel programs keep the console's early depth test
        // (`VICTORY_EARLY_DEPTH=1`): only while it is on, so that the
        // translations cached without it are still served without it.
        if victory_shader::emit::early_depth() {
            tracing::info!(
                "VICTORY_EARLY_DEPTH=1: pixel programs whose console code tests depth before them get the host's early depth-stencil test"
            );
            bytes.extend_from_slice(b"VICTORY_EARLY_DEPTH=1");
            bytes.push(0);
        }
        // And which clean-up passes ran over the translated code.
        bytes.extend_from_slice(&victory_shader::emit::shader_opt().to_le_bytes());
        bytes
    });
    let mut hash = blake3::Hasher::new();
    hash.update(fixed);
    for value in victory_shader::emit::host_settings() {
        hash.update(&value.to_le_bytes());
    }
    *hash.finalize().as_bytes()
}

/// What tells one set of translations from another ([`build`]).
pub(crate) fn translation() -> [u8; 32] {
    build()
}

/// What names a container that did not translate, for the list of them that
/// pipelines from pieces keep between runs (`pipeline::pieces`): the
/// container's BLAKE3 under the translator's identity ([`build`]), so that a
/// changed translator or setting never meets an entry of an older one.
/// Hashes only: nothing of the title's bytes goes into the list.
pub(crate) fn untranslated_key(container: &[u8]) -> [u8; 32] {
    let mut hash = blake3::Hasher::new();
    hash.update(&build());
    hash.update(blake3::hash(container).as_bytes());
    *hash.finalize().as_bytes()
}

/// Puts the translation of `container` into the cache before any title asks
/// for it (`victory shaders`): whether it was there already, or why it does
/// not translate. The host is opened first, as a run does: what the card
/// can do decides the form of some programs. The answer is this call's own
/// (other threads' translations do not change it), and "not there" when no
/// cache folder is open: nothing was kept then.
pub fn precompile(container: &[u8]) -> Result<bool, String> {
    let _ = crate::host::host();
    let done = looked_up(container).map(|(_, there)| there);
    // A container from pieces that does not translate goes into the list a
    // run refuses from (`pipeline::pieces`), as a run's own failure does:
    // the first run then refuses it at once instead of translating it again
    // on the title's thread. Nothing is written unless the run refuses.
    if done.is_err() {
        crate::pipeline::pieces::note_untranslated(container);
    }
    done
}

/// Whether the cache holds an entry for `container` under the key a run
/// with these settings on this card asks for, without translating it. The
/// host is opened first, as [`precompile`] does: what it tells the
/// translator is part of the key ([`build`]).
///
/// Only the entry's name is looked at. It is not decoded: one that does not
/// read back is translated by the run, as before. Nor is the list of static
/// samplers told (`pipeline::samplers::know`): it was written when the
/// entry was made.
pub fn cached_already(container: &[u8]) -> bool {
    let _ = crate::host::host();
    CACHE
        .get()
        .is_some_and(|cache| entry(cache, &build(), container).is_file())
}

/// Whether translating ahead of a run can be of any use here, or in a
/// plain sentence why not. Opens the host, as [`precompile`] does.
pub fn precompile_ready() -> Result<(), String> {
    // Without a device the translator keeps its default host facts (wave
    // width, view heap limit): translations would go under keys that no
    // run on this PC asks for.
    if crate::host::host().is_none() {
        return Err(
            "no Direct3D 12 device could be opened: shaders translated now would be stored under keys no run of the game looks up"
                .to_owned(),
        );
    }
    // Without a folder each shader would translate and be thrown away.
    if CACHE.get().is_none() {
        return Err(
            "the shader cache folder is not open (it was not named, or could not be made): nothing translated now would be kept"
                .to_owned(),
        );
    }
    Ok(())
}

/// The translation of a console shader container, from the cache when
/// there is one.
pub(crate) fn host_shader(container: &[u8]) -> Result<HostShader, String> {
    looked_up(container).map(|(shader, _)| shader)
}

/// [`host_shader`], and whether the translation came from the cache: the
/// one way to a translation, for a run and for the tools that translate
/// ahead of one, so both meet the same entries.
fn looked_up(container: &[u8]) -> Result<(HostShader, bool), String> {
    let translate = |c: &[u8]| victory_shader::emit::translate(c).map_err(|e| e.to_string());
    let (shader, there) = match CACHE.get() {
        Some(cache) => cached(cache, &build(), container, translate)?,
        // No folder: translated, and kept nowhere.
        None => (translate(container)?, false),
    };
    // Its static samplers into the list every process makes them from.
    #[cfg(windows)]
    crate::pipeline::samplers::know(&shader.static_samplers);
    Ok((shader, there))
}

/// The cache entry's converter: the build and the container in, the
/// encoded translation out. `ran` tells a miss from a hit.
struct Translate<F> {
    translate: F,
    ran: AtomicBool,
}

impl<F: Fn(&[u8]) -> Result<HostShader, String> + Send + Sync> Converter for Translate<F> {
    fn id(&self) -> &'static str {
        "shader.dxil"
    }
    fn version(&self) -> u32 {
        // The build fingerprint in the input does the versioning.
        1
    }
    fn convert(&self, input: &[u8]) -> anyhow::Result<Vec<u8>> {
        self.ran.store(true, Ordering::Relaxed);
        let shader = (self.translate)(&input[32..]).map_err(anyhow::Error::msg)?;
        Ok(encode(&shader))
    }
}

/// Where the cache keeps the translation of `container` under `build`,
/// made or not: the file [`cached`] reads and writes. The key is the
/// converter's name and version over the same input, so the converter here
/// is the same type with a translation that never runs.
fn entry(cache: &Cache, build: &[u8; 32], container: &[u8]) -> PathBuf {
    let input = [&build[..], container].concat();
    let converter = Translate {
        translate: |_: &[u8]| Err::<HostShader, String>(String::new()),
        ran: AtomicBool::new(false),
    };
    cache.path_for(&CacheKey::new(&converter, &input))
}

/// The translation of `container` under `build`, and whether it came from
/// the cache (false when `translate` ran for it now).
fn cached(
    cache: &Cache,
    build: &[u8; 32],
    container: &[u8],
    translate: impl Fn(&[u8]) -> Result<HostShader, String> + Send + Sync,
) -> Result<(HostShader, bool), String> {
    let input = [&build[..], container].concat();
    let converter = Translate {
        translate,
        ran: AtomicBool::new(false),
    };
    for _ in 0..2 {
        let path = cache
            .get_or_convert(&converter, &input)
            .map_err(|e| format!("{e:#}"))?;
        if let Some(shader) = std::fs::read(&path).ok().and_then(|b| decode(&b)) {
            let there = !converter.ran.load(Ordering::Relaxed);
            let (counter, what) = if there {
                (&HITS, "from the cache")
            } else {
                (&MISSES, "translated and cached")
            };
            counter.fetch_add(1, Ordering::Relaxed);
            tracing::debug!(path = %path.display(), "shader {what}");
            return Ok((shader, there));
        }
        tracing::debug!(path = %path.display(), "unreadable shader cache entry; translating again");
        let _ = std::fs::remove_file(&path);
    }
    // Twice unreadable: translated for this call alone, kept nowhere.
    MISSES.fetch_add(1, Ordering::Relaxed);
    (converter.translate)(container).map(|shader| (shader, false))
}

const MAGIC: &[u8; 4] = b"VSH1";
const STAGES: [HwStage; 8] = [
    HwStage::Ls,
    HwStage::Hs,
    HwStage::Es,
    HwStage::Gs,
    HwStage::Vs,
    HwStage::Ps,
    HwStage::Ms,
    HwStage::Cs,
];

fn root_code(r: RootType) -> u32 {
    match r {
        RootType::Constants => 0,
        RootType::Descriptor => 1,
        RootType::Table => 2,
        RootType::ImmediateSampler => 3,
        RootType::ResourceHeap => 4,
        RootType::SamplerHeap => 5,
        RootType::Other(x) => 6 + x,
    }
}

fn root_type(code: u32) -> RootType {
    match code {
        0 => RootType::Constants,
        1 => RootType::Descriptor,
        2 => RootType::Table,
        3 => RootType::ImmediateSampler,
        4 => RootType::ResourceHeap,
        5 => RootType::SamplerHeap,
        x => RootType::Other(x - 6),
    }
}

/// Little-endian words and length-prefixed lists.
fn encode(s: &HostShader) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    let word = |out: &mut Vec<u8>, v: u32| out.extend(v.to_le_bytes());
    let stage = STAGES.iter().position(|&x| x == s.stage).unwrap_or(0) as u32;
    word(&mut out, stage);
    word(&mut out, s.dxil.len() as u32);
    out.extend(&s.dxil);
    word(&mut out, s.user_data.len() as u32);
    for u in &s.user_data {
        for v in [u.index, u32::from(u.slot), root_code(u.root), u.dword] {
            word(&mut out, v);
        }
    }
    word(&mut out, s.samplers.len() as u32);
    for sampler in &s.samplers {
        for &v in sampler {
            word(&mut out, v);
        }
    }
    word(&mut out, s.static_samplers.len() as u32);
    for t in &s.static_samplers {
        let [u, v, w] = t.address;
        let words = [
            t.filter,
            u,
            v,
            w,
            t.mip_lod_bias.to_bits(),
            t.max_anisotropy,
            t.comparison,
            t.border,
            t.min_lod.to_bits(),
            t.max_lod.to_bits(),
        ];
        for v in words {
            word(&mut out, v);
        }
    }
    for slots in [&s.root_cbvs, &s.root_srvs, &s.root_uavs] {
        word(&mut out, slots.len() as u32);
        out.extend(slots);
    }
    word(&mut out, s.root_indexed_views.len() as u32);
    for view in &s.root_indexed_views {
        for value in [
            u32::from(view.table_slot),
            u32::from(view.constant_slot),
            view.constant_dword,
            view.byte_offset,
            u32::from(view.shift),
        ] {
            word(&mut out, value);
        }
    }
    // Where its walks of the title's ray tracing structures run (two dwords).
    for value in s.ray_tracing.words() {
        word(&mut out, value);
    }
    out
}

fn decode(bytes: &[u8]) -> Option<HostShader> {
    struct Reader<'a>(&'a [u8]);
    impl<'a> Reader<'a> {
        fn take(&mut self, n: usize) -> Option<&'a [u8]> {
            let (head, rest) = self.0.split_at_checked(n)?;
            self.0 = rest;
            Some(head)
        }
        fn word(&mut self) -> Option<u32> {
            Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
        }
        fn list(&mut self) -> Option<Vec<u8>> {
            let n = self.word()? as usize;
            Some(self.take(n)?.to_vec())
        }
    }
    let mut r = Reader(bytes);
    if r.take(4)? != MAGIC {
        return None;
    }
    let stage = *STAGES.get(r.word()? as usize)?;
    let dxil = r.list()?;
    let n = r.word()? as usize;
    let mut user_data = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        user_data.push(UserData {
            index: r.word()?,
            slot: u8::try_from(r.word()?).ok()?,
            root: root_type(r.word()?),
            dword: r.word()?,
        });
    }
    let n = r.word()? as usize;
    let mut samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        samplers.push([r.word()?, r.word()?, r.word()?, r.word()?]);
    }
    let n = r.word()? as usize;
    let mut static_samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        static_samplers.push(StaticSampler {
            filter: r.word()?,
            address: [r.word()?, r.word()?, r.word()?],
            mip_lod_bias: f32::from_bits(r.word()?),
            max_anisotropy: r.word()?,
            comparison: r.word()?,
            border: r.word()?,
            min_lod: f32::from_bits(r.word()?),
            max_lod: f32::from_bits(r.word()?),
        });
    }
    let root_cbvs = r.list()?;
    let root_srvs = r.list()?;
    let root_uavs = r.list()?;
    let n = r.word()? as usize;
    let mut root_indexed_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        root_indexed_views.push(RootIndexedView {
            table_slot: u8::try_from(r.word()?).ok()?,
            constant_slot: u8::try_from(r.word()?).ok()?,
            constant_dword: r.word()?,
            byte_offset: r.word()?,
            shift: u8::try_from(r.word()?).ok().filter(|&s| s < 32)?,
        });
    }
    // (an entry written before the walks were noted ends here: refused)
    let ray_tracing = RayTracing::from_words([r.word()?, r.word()?])?;
    r.0.is_empty().then_some(HostShader {
        stage,
        dxil,
        user_data,
        samplers,
        static_samplers,
        root_cbvs,
        root_srvs,
        root_uavs,
        root_indexed_views,
        ray_tracing,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shader() -> HostShader {
        HostShader {
            stage: HwStage::Ps,
            dxil: b"DXBC and the rest".to_vec(),
            user_data: vec![UserData {
                index: 8,
                slot: 1,
                root: RootType::Table,
                dword: 0,
            }],
            samplers: vec![[0x400, 0xc0_0000, 0x18f0_0000, 0]],
            static_samplers: vec![StaticSampler::from_words([
                0x400,
                0xc0_0000,
                0x18f0_0000,
                0,
            ])],
            root_cbvs: vec![2],
            root_srvs: vec![0, 3],
            root_uavs: vec![1],
            root_indexed_views: vec![RootIndexedView {
                table_slot: 1,
                constant_slot: 2,
                constant_dword: 3,
                byte_offset: 32,
                shift: 5,
            }],
            ray_tracing: RayTracing::Emulated(RayTracing::NOT_RECOGNISED),
        }
    }

    #[test]
    fn translations_come_back_from_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let build = [7u8; 32];
        let container = b"a console container".as_slice();
        let runs = AtomicU64::new(0);
        let translate = |_: &[u8]| {
            runs.fetch_add(1, Ordering::Relaxed);
            Ok(shader())
        };
        assert_eq!(cached(&cache, &build, container, translate), Ok((shader(), false)));
        assert_eq!(cached(&cache, &build, container, translate), Ok((shader(), true)));
        assert_eq!(runs.load(Ordering::Relaxed), 1, "the second came from disk");

        // Another build translates again.
        assert_eq!(cached(&cache, &[8; 32], container, translate), Ok((shader(), false)));
        assert_eq!(runs.load(Ordering::Relaxed), 2);

        // A damaged entry is a miss, translated and stored again.
        for e in walk(dir.path()) {
            std::fs::write(e, b"VSH1 broken").unwrap();
        }
        assert_eq!(cached(&cache, &build, container, translate), Ok((shader(), false)));
        assert_eq!(runs.load(Ordering::Relaxed), 3);
        assert_eq!(cached(&cache, &build, container, translate), Ok((shader(), true)));
        assert_eq!(runs.load(Ordering::Relaxed), 3);

        // Failures are not stored.
        let fail = |_: &[u8]| Err::<HostShader, _>("unsupported".to_owned());
        assert!(cached(&cache, &build, b"other", fail).is_err());
    }

    fn walk(dir: &std::path::Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            if e.path().is_dir() {
                files.extend(walk(&e.path()));
            } else {
                files.push(e.path());
            }
        }
        files
    }

    /// What a tool translates ahead of a run is the entry the run then
    /// reads: one file, named by the build and the container, found by
    /// name alone before and after it is made.
    #[test]
    fn an_entry_made_ahead_is_the_one_a_run_looks_up() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let build = [7u8; 32];
        let container = b"a console container".as_slice();
        let runs = AtomicU64::new(0);
        let translate = |_: &[u8]| {
            runs.fetch_add(1, Ordering::Relaxed);
            Ok(shader())
        };
        // Nothing yet, and looking does not translate or make anything.
        let file = entry(&cache, &build, container);
        assert!(!file.is_file());
        assert_eq!(runs.load(Ordering::Relaxed), 0);
        assert!(walk(dir.path()).is_empty());

        // Ahead of the run: translated once, kept in exactly that file.
        assert_eq!(cached(&cache, &build, container, translate), Ok((shader(), false)));
        assert_eq!(runs.load(Ordering::Relaxed), 1);
        assert!(file.is_file());
        assert_eq!(walk(dir.path()), [file.clone()]);
        assert_eq!(entry(&cache, &build, container), file);

        // The run: the same translation, from that file, with no second
        // translation and no second file.
        assert_eq!(cached(&cache, &build, container, translate), Ok((shader(), true)));
        assert_eq!(runs.load(Ordering::Relaxed), 1);
        assert_eq!(walk(dir.path()), [file.clone()]);

        // Another build (translator, switch or card) or another container
        // has an entry of its own, not made yet.
        let other = entry(&cache, &[8; 32], container);
        assert_ne!(other, file);
        assert!(!other.is_file());
        let other = entry(&cache, &build, b"another container");
        assert_ne!(other, file);
        assert!(!other.is_file());
    }

    /// A switch the translator reads either goes into the key or is known
    /// not to change a translation: one added there without a place here
    /// fails this, instead of serving one setting's translations to the
    /// other.
    #[test]
    fn every_switch_of_the_translator_is_keyed_or_named() {
        // Keyed by the value their own reader gives ([`build`]: the loop
        // limit, the group barriers, the early depth test, the clean-up
        // passes), and `VICTORY_RDNA_FLOAT` among the host's facts
        // (`host_settings`).
        const OWN_READER: [&str; 5] = [
            "VICTORY_EARLY_DEPTH",
            "VICTORY_GROUP_SYNC",
            "VICTORY_RDNA_FLOAT",
            "VICTORY_SHADER_LOOP_LIMIT",
            "VICTORY_SHADER_OPT",
        ];
        // Read where each is used: none of these changes what `translate`
        // gives for a container.
        const NOT_A_TRANSLATION: [&str; 18] = [
            // Which card the device is made on, and the software one: what
            // the card then tells the translator is keyed (`host_settings`).
            "VICTORY_ADAPTER",
            "VICTORY_WARP",
            // The debug layer of the translator's own test device.
            "VICTORY_D3D12_DEBUG",
            // Lines on stderr about a refusal or a wave form, nothing else.
            "VICTORY_DESC_WHY",
            "VICTORY_WAVE_WHY",
            // Counts of what was emitted, taken beside it.
            "VICTORY_SHADER_CENSUS",
            // Where `dxil.dll` is looked for, by tests and tools that
            // validate; `translate` does not load it.
            "VICTORY_DXIL",
            // Read by the translator's tests only: compilers, references,
            // dumps, and captured descriptions outside the repository.
            "VICTORY_CONSOLE_DXC",
            "VICTORY_DIFF_ONLY",
            "VICTORY_EMIT_DUMP",
            "VICTORY_PC_DXC",
            "VICTORY_PIPELINE_DUMP",
            "VICTORY_PROBE",
            "VICTORY_REF_PS",
            "VICTORY_REF_VS",
            // The folder of saved containers the walk survey test reads.
            "VICTORY_WALKS_DIR",
            // Not switches: the two values its `build.rs` hands `env!`.
            "VICTORY_SHADER_SOURCE_HASH",
            "VICTORY_SHADER_SWITCHES",
        ];
        let mut read = 0;
        for name in victory_shader::emit::switches() {
            read += 1;
            let places = [
                KEYED.contains(&name),
                OWN_READER.contains(&name),
                NOT_A_TRANSLATION.contains(&name),
            ];
            assert_eq!(
                places.iter().filter(|&&p| p).count(),
                1,
                "{name}: read by the translator; it belongs in KEYED if it changes emitted code, else in this test's list (keyed {}, own reader {}, no change {})",
                places[0],
                places[1],
                places[2]
            );
        }
        // (An empty list would pass everything above.)
        assert!(read >= KEYED.len(), "the translator's list of switches is empty or cut short");
        // And the key names nothing twice: each name once, in one order.
        for (i, name) in KEYED.iter().enumerate() {
            assert!(!KEYED[..i].contains(name), "{name} is keyed twice");
        }
    }

    #[test]
    fn entries_round_trip_and_reject_damage() {
        let bytes = encode(&shader());
        assert_eq!(decode(&bytes), Some(shader()));
        assert_eq!(decode(&bytes[..bytes.len() - 1]), None);
        assert_eq!(decode(&[bytes.as_slice(), &[0]].concat()), None);
        assert_eq!(decode(b"VSH0"), None);
    }
}
