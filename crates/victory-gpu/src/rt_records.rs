//! The top levels' instance records that lie on the card (`rt.rs`'s card
//! path): a top level whose records are in no upload memory of the list is
//! built from a copy of them that the card writes, by a pass recorded where
//! the title's own builder reads them.
//!
//! The title's CPU may not have written those records, its shaders may have
//! (a write that exists only on the card's copy of title memory), so they
//! are read where the card holds them, at the place of the build in the
//! list: [`crate::memory::card_pages`] says which copy and which byte each
//! page of them is at, and the pass reads the title's record from there,
//! swaps its bottom level for ours and writes it into the card-side instance
//! ring. What a swap needs to know of ours is a table ([`LookupTable`]) the
//! CPU writes before the build: every structure of ours by the title address
//! it stands for. A record whose bottom level has no such entry and can be
//! hit becomes a record of the veto's box instead, so every trace of that
//! top level ends on the veto and the title's own walk answers as it would
//! without ours (the per-record veto).
//!
//! This file holds what that decides without the device: where the records
//! lie in the copies ([`runs`]), the offsets a shader reads a record's words
//! at ([`word_at`]), the lookup table and its search ([`LookupTable`],
//! [`looked_up`]), what the pass writes ([`patched_reference`]) and what a
//! pass's counts say of its top level ([`verdict`]). The `#[cfg(windows)]`
//! part is the pass itself: its source, its pipeline and its recording.

use super::{INSTANCE_BYTES, MISSING_CAUSES, Refused, TOP_CAPACITY, TopAs};
// (What the reference of the pass, which the tests check it against, names.)
#[cfg(test)]
use super::{InstanceRecord, Missing, leaves};

/// Records a group of the pass takes: one a thread.
pub(crate) const GROUP: u32 = 64;
/// A row of the lookup table whose structure is ours (the table's
/// status word); any other status is [`Missing::index`].
pub(crate) const OURS: u32 = u32::MAX;

/// Words of a top level's verdict, in the cell the pass adds to: records
/// written, records that can never be hit, records that name no bottom level
/// of ours and can be hit, then those by cause ([`Missing::index`]).
pub(crate) const WRITTEN: usize = 0;
pub(crate) const INACTIVE: usize = 1;
pub(crate) const MISSING: usize = 2;
pub(crate) const BY: usize = 3;
/// Words of the counts the pass adds to.
pub(crate) const VERDICT_WORDS: usize = 3 + MISSING_CAUSES;
/// Rows of the lookup table whose naming the pass can say (past them it says
/// nothing, and a reader takes such a row as named).
pub(crate) const NAMED_ROWS: usize = 16384;
/// Words of the bits of the rows a pass named by a record: row n is bit
/// n % 32 of word n / 32 from [`NAMED_AT`] on.
pub(crate) const NAMED_WORDS: usize = NAMED_ROWS / 32;
/// The cell's word the rows' bits begin at (past the counts and the CPU's word).
pub(crate) const NAMED_AT: usize = 32;
/// Words of one cell of verdict memory (a cell a top level built on the card):
/// the counts and the CPU's word, then the bits of the rows named.
pub(crate) const CELL_WORDS: usize = NAMED_AT + NAMED_WORDS;

/// The words of a cell's bits that a table of `rows` rows can have set: the
/// ones a reader has to read (and clear).
pub(crate) fn named_words(rows: usize) -> usize {
    rows.min(NAMED_ROWS).div_ceil(32)
}
/// The cell's word only the CPU writes: 1 when the pass was not recorded for
/// lack of a place for the records (the veto was built instead), 2 when the
/// list was not recorded at all.
pub(crate) const UNREAD_WORD: usize = 31;
/// The list of the build was not recorded: nothing says anything of it.
pub(crate) const UNREAD_UNRECORDED: u32 = 2;
/// No copy of the records was there when the build was recorded.
pub(crate) const UNREAD_NO_COPY: u32 = 1;

/// Bytes of a page of title memory by address (`crate::memory::PAGE`).
const PAGE: u64 = 1 << 16;
#[cfg(windows)]
const _: () = assert!(PAGE == crate::memory::PAGE);

/// Pages of title memory a top level's records may lie over at most: a top
/// level of [`TOP_CAPACITY`] records, and a page more each side for a start
/// that is not on a page.
pub(crate) const RECORD_PAGES_MOST: usize = (TOP_CAPACITY as u64 * INSTANCE_BYTES as u64 / PAGE) as usize + 2;

// (The pass counts into a group's shared words, then adds them to the cell
// with one thread each; the CPU's word is past the counts.)
const _: () = assert!(VERDICT_WORDS <= GROUP as usize);
const _: () = assert!(UNREAD_WORD >= VERDICT_WORDS && UNREAD_WORD < NAMED_AT);

// ---------------------------------------------------------------------------
// Where the records lie
// ---------------------------------------------------------------------------

/// A stretch of the records that lie in one copy, whole pages one after the
/// other: where the pass reads them, and which of them it is to patch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Run<C> {
    /// The copy of title memory that holds the stretch.
    pub copy: C,
    /// The stretch in bytes from the records' start.
    pub from: u64,
    pub to: u64,
    /// The byte of the copy the stretch's first byte is at.
    pub at: u64,
    /// The records the stretch starts: from the first that begins at or after
    /// `from`, to the end of the last that begins before `to` (a record that
    /// begins in the stretch and reaches over its end is the stretch's, and
    /// its last words are read from the next stretch's copy).
    pub first: u32,
    pub end: u32,
}

/// Where a top level's `count` records, that begin at title address `at`,
/// lie on the card: `pages` says it page by page from the one `at` lies in
/// (the copy and the page's byte in it, or None, as `crate::memory::
/// card_pages`), `key` names a copy. Pages that follow each other in one copy
/// are one run. None when the records cannot be read whole by a root view of
/// dwords: there are none, they do not start on a dword, a page they lie over
/// is missing or has no place, or a run's first byte is not on a dword in
/// its copy (a title buffer's copy begins at the buffer's own start, which
/// need not be on a dword).
pub(crate) fn runs<C: Clone>(at: u64, count: u32, page_bytes: u64, pages: Vec<Option<(C, u64)>>, key: impl Fn(&C) -> u64) -> Option<Vec<Run<C>>> {
    if count == 0 || page_bytes == 0 || !at.is_multiple_of(4) {
        return None;
    }
    let total = u64::from(count) * INSTANCE_BYTES as u64;
    // (The shader's offsets are dwords' bytes from the records' start.)
    u32::try_from(total).ok()?;
    let end = at.checked_add(total)?;
    let first_page = at / page_bytes;
    let needed = (end - 1) / page_bytes - first_page + 1;
    if (pages.len() as u64) < needed {
        return None;
    }
    let mut out: Vec<Run<C>> = Vec::new();
    for (n, page) in pages.into_iter().take(needed as usize).enumerate() {
        // (A page without a place: the records cannot be read whole.)
        let (copy, offset) = page?;
        let page_start = (first_page + n as u64) * page_bytes;
        // The page's bytes of the records, from their start.
        let from = page_start.saturating_sub(at);
        let to = (page_start + page_bytes).min(end) - at;
        // The byte of the copy the page's first byte of records is at.
        let place = offset.checked_add(at + from - page_start)?;
        // One more page of the run before it: the same copy, the next page's
        // bytes where this one's end.
        if let Some(last) = out.last_mut()
            && key(&last.copy) == key(&copy)
            && last.at + (last.to - last.from) == place
            && last.to == from
        {
            last.to = to;
            continue;
        }
        out.push(Run { copy, from, to, at: place, first: 0, end: 0 });
    }
    for run in &mut out {
        // (A root view's address is dwords' bytes from the buffer's start.)
        if !run.at.is_multiple_of(4) {
            return None;
        }
        run.first = u32::try_from(run.from.div_ceil(INSTANCE_BYTES as u64)).ok()?;
        run.end = u32::try_from(run.to.div_ceil(INSTANCE_BYTES as u64).min(u64::from(count))).ok()?;
    }
    Some(out)
}

/// The offsets the pass reads the dword `rel` bytes from the records' start
/// at, for a run that holds `run_from..run_to`: whether it is in the run,
/// and the byte offsets it loads from the run's view and from the next run's
/// view. Both loads are always made (a root view has no bounds check, and a
/// load the shader's `?:` would skip may be made all the same), so the view
/// not chosen is read at 0, where every bound view holds a dword; the choice
/// is made afterwards. Wrapping, as the shader's dwords are.
#[cfg(test)]
pub(crate) fn word_at(rel: u32, run_from: u32, run_to: u32) -> (bool, u32, u32) {
    let in_a = rel < run_to;
    let off_a = if in_a { rel.wrapping_sub(run_from) } else { 0 };
    let off_b = if in_a { 0 } else { rel.wrapping_sub(run_to) };
    (in_a, off_a, off_b)
}

// ---------------------------------------------------------------------------
// The lookup table
// ---------------------------------------------------------------------------

/// What the pass knows of ours: every structure of ours by the title address
/// it stands for, and every address whose last build was refused, in two
/// sorted lists the shader searches by bisection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LookupTable {
    /// Sorted by title start: its low and high dwords, the title's length
    /// (up to `u32::MAX`), the status ([`OURS`], or [`Missing::index`] of
    /// why it is not to be named yet: 0 or 1), our address's low and high
    /// dwords, its contribution ([`leaves::contribution`]), and 0.
    pub rows: Vec<[u32; 8]>,
    /// Sorted by title start: its low and high dwords, [`Missing::index`] of
    /// the refusal, and 0.
    pub refused: Vec<[u32; 4]>,
}

impl LookupTable {
    /// Bytes of the table in memory: the rows, then the refused.
    pub(crate) fn bytes(&self) -> u64 {
        (self.rows.len() * size_of::<[u32; 8]>() + self.refused.len() * size_of::<[u32; 4]>()) as u64
    }

    /// Writes the table from `data` on, in order (it is write-combined
    /// memory: written once, never read).
    ///
    /// # Safety
    ///
    /// `data` holds `self.bytes()` writable bytes, 4-aligned.
    pub(crate) unsafe fn written(&self, data: *mut u32) {
        let mut at = data;
        for row in &self.rows {
            // SAFETY: inside the `bytes()` the caller gives, in order.
            unsafe {
                std::ptr::copy_nonoverlapping(row.as_ptr(), at, row.len());
                at = at.add(row.len());
            }
        }
        for row in &self.refused {
            // SAFETY: as above.
            unsafe {
                std::ptr::copy_nonoverlapping(row.as_ptr(), at, row.len());
                at = at.add(row.len());
            }
        }
    }
}

/// What `table` says of the title's structure at `addr`, as the shader's
/// search does: an exact row of ours gives its address and contribution (or,
/// before it may be named, [`Missing::NotYet`]); else an exact refusal gives
/// [`Missing::Refused`]; else, if the row below `addr` reaches over it, it is
/// [`Missing::Inside`]; else [`Missing::Never`]. The same order as
/// `StructureMap::lookup` and its `missing`.
#[cfg(test)]
pub(crate) fn looked_up(table: &LookupTable, addr: u64) -> Result<(u64, u32), Missing> {
    let start_of = |row: &[u32; 8]| u64::from(row[0]) | u64::from(row[1]) << 32;
    // The rows at or below addr, and the last of them.
    let below = table.rows.partition_point(|row| start_of(row) <= addr);
    let last = below.checked_sub(1).and_then(|n| table.rows.get(n));
    if let Some(row) = last.filter(|row| start_of(row) == addr) {
        return if row[3] == OURS { Ok((u64::from(row[4]) | u64::from(row[5]) << 32, row[6])) } else { Err(Missing::from_index(row[3])) };
    }
    let refused_at = |row: &[u32; 4]| u64::from(row[0]) | u64::from(row[1]) << 32;
    if let Ok(n) = table.refused.binary_search_by_key(&addr, refused_at) {
        return Err(Missing::from_index(table.refused[n][2]));
    }
    // (Reaches over it: its length, clamped to 32 bits, from its start.)
    if last.is_some_and(|row| addr - start_of(row) < u64::from(row[2])) {
        return Err(Missing::Inside);
    }
    Err(Missing::Never)
}

/// A veto record: the veto's top level as the card builds it, every mask bit,
/// no flags, no transform, `bottom` its bottom level's card address. The one
/// record of `build_veto`, byte for byte.
#[cfg(test)]
pub(crate) fn veto_record(bottom: u64) -> InstanceRecord {
    InstanceRecord {
        transform: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0],
        id_mask: 0xFF00_0000,
        contribution_flags: 0,
        structure: bottom,
    }
}

/// What the pass writes for the title's records `src` and the verdict words
/// it adds to, as the shader does it (the reference it is checked against).
/// A record that names no bottom level (structure 0) goes over as it is.
/// One that names ours has our address and contribution in it; one that
/// names none of ours is a veto record when its mask is not 0 (counted as
/// missing, and by cause) and else becomes structure 0, its contribution the
/// title's, counted as inactive, as `patch_instances` does it.
#[cfg(test)]
pub(crate) fn patched_reference(src: &[InstanceRecord], table: &LookupTable, veto_bottom: u64) -> (Vec<InstanceRecord>, [u32; VERDICT_WORDS]) {
    let mut words = [0u32; VERDICT_WORDS];
    let mut out = Vec::with_capacity(src.len());
    for &record in src {
        let mut record = record;
        let active = record.id_mask >> 24 != 0;
        words[WRITTEN] += 1;
        if record.structure == 0 {
            words[INACTIVE] += 1;
        } else {
            match looked_up(table, record.structure) {
                Ok((va, contribution)) => {
                    record.structure = va;
                    record.contribution_flags = leaves::with_contribution(record.contribution_flags, contribution);
                    if !active {
                        words[INACTIVE] += 1;
                    }
                }
                Err(why) if active => {
                    record = veto_record(veto_bottom);
                    words[MISSING] += 1;
                    words[BY + why.index()] += 1;
                }
                Err(_) => {
                    record.structure = 0;
                    words[INACTIVE] += 1;
                }
            }
        }
        out.push(record);
    }
    (out, words)
}

/// The bits of the rows of `table` that the title's records `src` name by an
/// exact row (ours, or not yet to be named), as the pass adds them to the
/// cell: row n is bit n % 32 of word n / 32.
#[cfg(test)]
pub(crate) fn named_reference(src: &[InstanceRecord], table: &LookupTable) -> Vec<u32> {
    let start_of = |row: &[u32; 8]| u64::from(row[0]) | u64::from(row[1]) << 32;
    let mut bits = vec![0u32; NAMED_WORDS];
    for record in src.iter().filter(|r| r.structure != 0) {
        if let Ok(n) = table.rows.binary_search_by_key(&record.structure, start_of)
            && n < NAMED_ROWS
        {
            bits[n / 32] |= 1 << (n % 32);
        }
    }
    bits
}

// ---------------------------------------------------------------------------
// What a top level built on the card was
// ---------------------------------------------------------------------------

/// What a cell of verdict memory says of its top level, once the list has
/// run.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Verdict {
    /// The list was not recorded: said nowhere, counted nowhere.
    Unrecorded,
    /// The pass was not recorded: no copy of the records was there (the
    /// veto was built instead).
    Unread,
    /// The pass wrote nothing: its list has not run, or never will.
    NotRun,
    /// What the pass found, as the CPU's path would have said of it.
    As(TopAs),
}

/// The verdict of a cell of `count` records, from the words the CPU and the
/// card left in it. A list submitted more than once adds its counts each
/// time: they are divided by how many times the records were written; a
/// total that is not a whole number of lists is a short read.
pub(crate) fn verdict(count: u32, cell: &[u32; CELL_WORDS]) -> Verdict {
    match cell[UNREAD_WORD] {
        0 => {}
        UNREAD_UNRECORDED => return Verdict::Unrecorded,
        _ => return Verdict::Unread,
    }
    let written = cell[WRITTEN];
    if written == 0 || count == 0 {
        return Verdict::NotRun;
    }
    if !written.is_multiple_of(count) {
        return Verdict::As(TopAs::Veto(Refused::ShortRecords));
    }
    let runs = written / count;
    if cell[MISSING] / runs > 0 {
        let by: [u32; MISSING_CAUSES] = std::array::from_fn(|i| cell[BY + i] / runs);
        return Verdict::As(TopAs::Missing(by));
    }
    Verdict::As(TopAs::Whole(count))
}

// ---------------------------------------------------------------------------
// The pass
// ---------------------------------------------------------------------------

/// The pass, its pipeline, and its recording into the title's lists.
///
/// The pass runs where the list's calls are translated, after the title's
/// own builder wrote the records (so the copies of title memory hold what
/// the title's build reads) and before our top level is built from what it
/// writes.
#[cfg(windows)]
pub(crate) mod card {
    use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
    use windows::Win32::Graphics::Direct3D::ID3DBlob;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::core::s;

    use super::{BY, GROUP, INACTIVE, MISSING, NAMED_AT, NAMED_ROWS, NAMED_WORDS, OURS, Run, VERDICT_WORDS, WRITTEN};
    use super::super::{MISSING_CAUSES, Missing, leaves};

    /// What a dispatch of the pass is bound to besides the copies.
    #[derive(Clone, Copy, Debug)]
    pub(crate) struct Binds {
        /// The records' title address and count (said once, and the runs'
        /// base).
        pub at: u64,
        pub count: u32,
        /// Card address of the records the pass writes (the instance ring).
        pub instances: u64,
        /// Card address of the lookup table and the counts of its two lists.
        pub table: u64,
        pub rows: u32,
        pub refused: u32,
        /// Card address of the cell the pass adds its counts to.
        pub verdict: u64,
        /// Card address of the veto's bottom level.
        pub veto_bottom: u64,
    }

    /// The pass's source: [`BODY`] after the constants it shares with the
    /// CPU's reference.
    pub(crate) fn source() -> String {
        format!(
            "static const uint GROUP = {GROUP}u;\nstatic const uint OURS = {OURS:#x}u;\nstatic const uint VERDICT_WORDS = {VERDICT_WORDS}u;\n\
             static const uint WRITTEN = {WRITTEN}u;\nstatic const uint INACTIVE = {INACTIVE}u;\nstatic const uint MISSING = {MISSING}u;\n\
             static const uint BY = {BY}u;\nstatic const uint MISSING_CAUSES = {MISSING_CAUSES}u;\n\
             static const uint NAMED_AT = {NAMED_AT}u;\nstatic const uint NAMED_ROWS = {NAMED_ROWS}u;\nstatic const uint NAMED_WORDS = {NAMED_WORDS}u;\n\
             static const uint INSIDE = {}u;\nstatic const uint NEVER = {}u;\nstatic const uint NO_LEAVES = {:#x}u;\n{BODY}",
            Missing::Inside.index(),
            Missing::Never.index(),
            leaves::NO_LEAVES,
        )
    }

    /// The pass. A thread a record. Reads the record from the copy of title
    /// memory it is in (`run_a`, and the dwords past its end from the next
    /// run's copy, `run_b`), names ours by bisection in the lookup table,
    /// writes the record patched, and counts what it found into the group's
    /// words, added to the cell once a group.
    const BODY: &str = r#"
#define RS "RootConstants(num32BitConstants=8, b0), SRV(t0), UAV(u0), UAV(u1), UAV(u2), UAV(u3)"
cbuffer Step : register(b0) {
    // The records this dispatch patches: first up to end.
    uint first;
    uint end;
    // The run in run_a, in bytes from the records' start: its first byte
    // and the byte where the next run's copy begins.
    uint run_from;
    uint run_to;
    // The lookup table's rows, and its refused (after the rows).
    uint rows;
    uint refused;
    // The veto's bottom level.
    uint veto_lo;
    uint veto_hi;
};
// The lookup table.
ByteAddressBuffer lookup : register(t0);
// The records written, the run's copy, the next run's copy (the same
// buffer for the last run, which reads nothing past its end), and the cell
// the counts are added to.
RWByteAddressBuffer records : register(u0);
RWByteAddressBuffer run_a : register(u1);
RWByteAddressBuffer run_b : register(u2);
RWByteAddressBuffer verdict : register(u3);
groupshared uint counted[VERDICT_WORDS];
// The rows of the table the group's records named, a bit a row.
groupshared uint seen[NAMED_WORDS];
bool below(uint2 x, uint2 y) {
    return x.y < y.y || (x.y == y.y && x.x < y.x);
}
// A dword of the title's records, rel bytes from their start. Both loads are
// always in range (a root view has no bounds check, and a ?: may run both
// sides): the view not chosen is read at 0, which every bound view holds,
// and one is selected afterwards.
uint title_word(uint rel) {
    bool in_a = rel < run_to;
    uint a = run_a.Load(in_a ? rel - run_from : 0u);
    uint b = run_b.Load(in_a ? 0u : rel - run_to);
    return in_a ? a : b;
}
// What the table says of the title's structure at addr: OURS, with our
// address and contribution, or why there is none (the index of why). An
// exact row of the table also says which row it was (else NAMED_ROWS).
uint named(uint2 addr, out uint2 va, out uint contribution, out uint row) {
    va = uint2(0, 0);
    contribution = 0;
    row = NAMED_ROWS;
    // The rows at or below addr: bisect for the first that is above it.
    uint lo = 0;
    uint hi = rows;
    [loop] while (lo < hi) {
        uint mid = (lo + hi) >> 1;
        if (below(addr, lookup.Load2(mid * 32))) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    bool inside = false;
    if (lo > 0) {
        uint at = (lo - 1) * 32;
        uint2 start = lookup.Load2(at);
        uint len = lookup.Load(at + 8);
        // An exact row: ours, or ours not yet to be named.
        if (start.x == addr.x && start.y == addr.y) {
            uint status = lookup.Load(at + 12);
            row = lo - 1;
            if (status == OURS) {
                va = lookup.Load2(at + 16);
                contribution = lookup.Load(at + 24);
            }
            return status;
        }
        // Else whether the row below reaches over it.
        uint low = addr.x - start.x;
        uint high = addr.y - start.y - (addr.x < start.x ? 1u : 0u);
        inside = high == 0 && low < len;
    }
    // An address whose last build of ours was refused.
    uint base = rows * 32;
    lo = 0;
    hi = refused;
    [loop] while (lo < hi) {
        uint mid = (lo + hi) >> 1;
        uint2 s = lookup.Load2(base + mid * 16);
        if (s.x == addr.x && s.y == addr.y) {
            return lookup.Load(base + mid * 16 + 8);
        }
        if (below(addr, s)) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    return inside ? INSIDE : NEVER;
}
[RootSignature(RS)]
[numthreads(GROUP, 1, 1)]
void main(uint3 group : SV_GroupID, uint gi : SV_GroupIndex) {
    if (gi < VERDICT_WORDS) {
        counted[gi] = 0;
    }
    for (uint i = gi; i < NAMED_WORDS; i += GROUP) {
        seen[i] = 0;
    }
    GroupMemoryBarrierWithGroupSync();
    uint r = first + group.x * GROUP + gi;
    if (r < end) {
        uint rel = r * 64;
        uint w[16];
        [unroll] for (uint k = 0; k < 16; k++) {
            w[k] = title_word(rel + k * 4);
        }
        bool active = (w[12] >> 24) != 0;
        bool veto = false;
        InterlockedAdd(counted[WRITTEN], 1);
        if (w[14] == 0 && w[15] == 0) {
            // No bottom level named: the record goes over as it is.
            InterlockedAdd(counted[INACTIVE], 1);
        } else {
            uint2 va;
            uint contribution;
            uint row;
            uint got = named(uint2(w[14], w[15]), va, contribution, row);
            // The row a record names is noted (a row past the bits says nothing).
            if (row < NAMED_ROWS) {
                InterlockedOr(seen[row >> 5], 1u << (row & 31));
            }
            if (got == OURS) {
                w[14] = va.x;
                w[15] = va.y;
                w[13] = (w[13] & ~NO_LEAVES) | (contribution & NO_LEAVES);
                if (!active) {
                    InterlockedAdd(counted[INACTIVE], 1);
                }
            } else if (active) {
                // One that can be hit and is not ours: the veto's box.
                veto = true;
                InterlockedAdd(counted[MISSING], 1);
                InterlockedAdd(counted[BY + min(got, MISSING_CAUSES - 1)], 1);
            } else {
                w[14] = 0;
                w[15] = 0;
                InterlockedAdd(counted[INACTIVE], 1);
            }
        }
        if (veto) {
            // Identity rows (1.0 is 0x3f800000), every mask bit, no flags.
            w[0] = 0x3f800000; w[1] = 0; w[2] = 0; w[3] = 0;
            w[4] = 0; w[5] = 0x3f800000; w[6] = 0; w[7] = 0;
            w[8] = 0; w[9] = 0; w[10] = 0x3f800000; w[11] = 0;
            w[12] = 0xff000000;
            w[13] = 0;
            w[14] = veto_lo;
            w[15] = veto_hi;
        }
        records.Store4(r * 64, uint4(w[0], w[1], w[2], w[3]));
        records.Store4(r * 64 + 16, uint4(w[4], w[5], w[6], w[7]));
        records.Store4(r * 64 + 32, uint4(w[8], w[9], w[10], w[11]));
        records.Store4(r * 64 + 48, uint4(w[12], w[13], w[14], w[15]));
    }
    GroupMemoryBarrierWithGroupSync();
    // One thread a word adds the group's counts to the cell.
    if (gi < VERDICT_WORDS && counted[gi] != 0) {
        uint was;
        verdict.InterlockedAdd(gi * 4, counted[gi], was);
    }
    // The rows the group named are added to the cell's bits (only the words
    // the table's rows reach are looked at).
    uint used = (min(rows, NAMED_ROWS) + 31) >> 5;
    for (uint j = gi; j < used; j += GROUP) {
        if (seen[j] != 0) {
            uint was_bits;
            verdict.InterlockedOr((NAMED_AT + j) * 4, seen[j], was_bits);
        }
    }
}
"#;

    /// The pass compiled from [`source`] (its root signature inside it):
    /// the root signature and the pipeline.
    pub(crate) fn compiled(device: &ID3D12Device) -> Result<(ID3D12RootSignature, ID3D12PipelineState), String> {
        let source = source();
        let mut code: Option<ID3DBlob> = None;
        let mut errors: Option<ID3DBlob> = None;
        // SAFETY: the source and names live through the call; out pointers ours.
        let made = unsafe {
            D3DCompile(source.as_ptr().cast(), source.len(), s!("records"), None, None, s!("main"), s!("cs_5_1"), 0, 0, &mut code, Some(&mut errors))
        };
        if let Err(e) = made {
            let said = errors.map_or_else(String::new, |errors| {
                // SAFETY: the blob's own bytes.
                let text = unsafe { std::slice::from_raw_parts(errors.GetBufferPointer().cast::<u8>(), errors.GetBufferSize()) };
                String::from_utf8_lossy(text).into_owned()
            });
            return Err(format!("the pass over the title's instance records does not compile ({e}): {said}"));
        }
        let code = code.ok_or("the pass over the title's instance records compiled to nothing")?;
        // SAFETY: the blob's own bytes, alive for the calls; the root
        // signature is inside the shader.
        unsafe {
            let bytes = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
            let root: ID3D12RootSignature =
                device.CreateRootSignature(0, bytes).map_err(|e| format!("the records' root signature is not made ({e})"))?;
            let pso: ID3D12PipelineState = device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() },
                    ..Default::default()
                })
                .map_err(|e| format!("the records' pipeline is not made ({e})"))?;
            Ok((root, pso))
        }
    }

    /// Records the pass into `list`, one dispatch a run of `runs` that has
    /// records to patch, bound to the table, the records' room and the cell
    /// of `binds`, `va` giving a copy's card address. Sets the pass as the
    /// list's compute root signature and pipeline. The first call of the run
    /// says what it is for, once.
    ///
    /// # Safety
    ///
    /// `list` is being recorded; every address names memory that lives until
    /// the list has run: the table readable, the records, the cell and every
    /// run's copy able to take unordered access. The runs came from [`super::
    /// runs`] (a view base on a dword, a view that holds the dword at its
    /// start).
    pub(crate) unsafe fn dispatched<C>(
        list: &ID3D12GraphicsCommandList,
        (root, pso): (&ID3D12RootSignature, &ID3D12PipelineState),
        binds: &Binds,
        runs: &[Run<C>],
        va: impl Fn(&C) -> u64,
    ) {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::info!(
                "host ray tracing: the first top level built from records on the card: {} records at {:#x} in {} runs, {} of ours named by the table, {} refused",
                binds.count,
                binds.at,
                runs.len(),
                binds.rows,
                binds.refused,
            )
        });
        // SAFETY: as the caller says.
        unsafe {
            list.SetComputeRootSignature(root);
            list.SetPipelineState(pso);
            list.SetComputeRootShaderResourceView(1, binds.table);
            list.SetComputeRootUnorderedAccessView(2, binds.instances);
            list.SetComputeRootUnorderedAccessView(5, binds.verdict);
            for (n, run) in runs.iter().enumerate().filter(|(_, run)| run.first < run.end) {
                // The run's own bytes, and the next run's (the last run's
                // own again: it reads nothing past its end).
                let here = va(&run.copy) + run.at;
                let next = runs.get(n + 1).map_or(here, |next| va(&next.copy) + next.at);
                list.SetComputeRootUnorderedAccessView(3, here);
                list.SetComputeRootUnorderedAccessView(4, next);
                let step = [
                    run.first,
                    run.end,
                    run.from as u32,
                    run.to as u32,
                    binds.rows,
                    binds.refused,
                    binds.veto_bottom as u32,
                    (binds.veto_bottom >> 32) as u32,
                ];
                list.SetComputeRoot32BitConstants(0, step.len() as u32, step.as_ptr().cast(), 0);
                list.Dispatch((run.end - run.first).div_ceil(GROUP), 1, 1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A copy, as a number, for tests that need no real one.
    fn page(copy: u32, offset: u64) -> Option<(u32, u64)> {
        Some((copy, offset))
    }

    const P: u64 = 4096;

    /// Records in one copy, on pages that follow each other, are one run
    /// that starts at the records' first byte.
    #[test]
    fn records_in_one_copy_are_one_run() {
        // 100 records (6400 bytes) from 0x1040: over pages 1 and 2.
        let at = 0x1040u64;
        let pages = vec![page(7, 0x4000), page(7, 0x5000)];
        let runs = runs(at, 100, P, pages, |&c| u64::from(c)).unwrap();
        assert_eq!(runs.len(), 1);
        let r = &runs[0];
        assert_eq!((r.copy, r.from, r.to, r.at, r.first, r.end), (7, 0, 6400, 0x4040, 0, 100));
        // A start on a page's first byte, and an end on a page's last.
        let runs = runs_of(0x2000, 64, vec![page(1, 0x100)]);
        assert_eq!((runs[0].at, runs[0].to, runs[0].end), (0x100, 4096, 64));
    }

    /// `runs` on the numbers a test names a copy by.
    fn runs_of(at: u64, count: u32, pages: Vec<Option<(u32, u64)>>) -> Vec<Run<u32>> {
        runs(at, count, P, pages, |&c| u64::from(c)).unwrap()
    }

    /// Records over pages of other copies, or not following each other in
    /// one, are a run each; a record that lies over two of them is the first
    /// run's and is read from both (its first words from the first's copy,
    /// the rest from the next).
    #[test]
    fn records_over_pages_of_other_copies_are_a_run_each_and_a_record_over_two_reads_both() {
        // From a start 16 past a record's boundary, 20 records over the end
        // of page 5 and the page after.
        let at = 5 * P + P - 432;
        assert_eq!(at % 64, 16);
        let runs = runs_of(at, 20, vec![page(1, 0x3000), page(2, 0x400)]);
        assert_eq!(runs.len(), 2);
        // The first stretch is 432 bytes: records 0 to 6, the last of them
        // reaching 16 bytes over its end.
        assert_eq!((runs[0].from, runs[0].to, runs[0].first, runs[0].end), (0, 432, 0, 7));
        assert_eq!(runs[0].at, 0x3000 + P - 432);
        // The second begins with the first record that starts in it.
        assert_eq!((runs[1].from, runs[1].to, runs[1].first, runs[1].end), (432, 1280, 7, 20));
        assert_eq!(runs[1].at, 0x400);
        // Every record is some run's, once.
        let mut seen = vec![0; 20];
        for r in &runs {
            for n in r.first..r.end {
                seen[n as usize] += 1;
            }
        }
        assert!(seen.iter().all(|&n| n == 1), "{seen:?}");
        // The same copy, but the second page's place does not follow the
        // first's: two runs.
        let apart = runs_of(at, 20, vec![page(1, 0x3000), page(1, 0x9000)]);
        assert_eq!(apart.len(), 2);
        // Followed: one.
        let joined = runs_of(at, 20, vec![page(1, 0x3000), page(1, 0x3000 + P)]);
        assert_eq!(joined.len(), 1);
        assert_eq!((joined[0].from, joined[0].to), (0, 1280));
    }

    /// Records are not read when one page they lie over has no place, the
    /// pages are fewer than their range, they do not start on a dword, there
    /// are none, or a run's base in its copy is not on a dword.
    #[test]
    fn records_with_a_page_without_a_place_are_not_read() {
        let key = |&c: &u32| u64::from(c);
        let at = 0x1040u64;
        // A page with no place.
        assert!(runs(at, 100, P, vec![page(1, 0), None], key).is_none());
        // Fewer pages than the range spans.
        assert!(runs(at, 100, P, vec![page(1, 0)], key).is_none());
        // More are fine (the lookup is asked for more than it needs).
        assert!(runs(at, 100, P, vec![page(1, 0), page(1, P), page(1, 2 * P)], key).is_some());
        // Not on a dword, none.
        assert!(runs(at + 2, 100, P, vec![page(1, 0), page(1, P)], key).is_none());
        assert!(runs(at, 0, P, vec![page(1, 0)], key).is_none());
        // A copy's page that is not on a dword in it (a title buffer that
        // begins off a dword): the run's base is not either.
        assert!(runs(at, 100, P, vec![page(1, 2), page(1, 2 + P)], key).is_none());
        // (The second run's base not on a dword, the first's is.)
        assert!(runs(at, 100, P, vec![page(1, 0), page(2, 2)], key).is_none());
    }

    /// Both loads of a word are inside their views, whichever side of a
    /// run's end the word is on: the view not chosen is read at 0.
    #[test]
    fn a_words_offsets_stay_inside_both_views() {
        // The straddling record of the run test: 7 records over 432 bytes,
        // the last of them 16 bytes past; and the last run, whose next view
        // is its own.
        let (from, to, total) = (0u32, 432u32, 1280u32);
        let first_len = 432;
        let second_len = total - 432;
        for rel in (0..7 * 64 + 64).step_by(4) {
            let (in_a, a, b) = word_at(rel, from, to);
            assert_eq!(in_a, rel < to);
            if in_a {
                // In the first view, the other read at 0.
                assert!(a + 4 <= first_len && b == 0, "{rel}");
            } else {
                assert!(a == 0 && b + 4 <= second_len, "{rel}");
            }
        }
        // Every word of the last run's records: always in it, never past it
        // (its end is the records' end).
        for rel in (432..total).step_by(4) {
            let (in_a, a, b) = word_at(rel, 432, total);
            assert!(in_a && a + 4 <= total - 432 && b == 0, "{rel}");
        }
        // Wrapping, as the shader's dwords: a word before the run's start is
        // far past it, which the run's records never have.
        assert_eq!(word_at(0, 8, 64).1, 0u32.wrapping_sub(8));
    }

    /// A record of `mask` naming `structure`.
    fn record(mask: u32, flags: u32, structure: u64) -> InstanceRecord {
        InstanceRecord {
            transform: [2.0, 0.0, 0.0, 1.0, 0.0, 2.0, 0.0, 2.0, 0.0, 0.0, 2.0, 3.0],
            id_mask: mask,
            contribution_flags: flags,
            structure,
        }
    }

    /// A table of ours at 0x100 (with a table of leaves), one not to be
    /// named yet (twice, retried or not), and a refusal, for the tests.
    pub(super) fn table() -> LookupTable {
        let row = |start: u64, len: u32, status: u32, va: u64, contribution: u32| {
            [start as u32, (start >> 32) as u32, len, status, va as u32, (va >> 32) as u32, contribution, 0]
        };
        LookupTable {
            rows: vec![
                row(0x100, 0x80, OURS, 0x7_0000_1000, 5),
                row(0x200, 0x40, Missing::NotYet { retried: false }.index() as u32, 0, 0),
                row(0x300, 0x40, Missing::NotYet { retried: true }.index() as u32, 0, 0),
                row(0xd_0000_0100, 0x1000, OURS, 0x7_0000_2000, leaves::NO_LEAVES),
            ],
            refused: vec![[0x150, 0, Missing::Refused(Refused::NoCopy).index() as u32, 0], [0xd_0000_0100u64 as u32, 0xd, Missing::Refused(Refused::Boxes).index() as u32, 0]],
        }
    }

    /// The search answers in the map's order: an exact row, a refusal, inside
    /// a row's length, never.
    #[test]
    fn the_search_answers_exact_refused_inside_then_never() {
        let t = table();
        assert_eq!(looked_up(&t, 0x100), Ok((0x7_0000_1000, 5)));
        assert_eq!(looked_up(&t, 0xd_0000_0100), Ok((0x7_0000_2000, leaves::NO_LEAVES)));
        assert_eq!(looked_up(&t, 0x200), Err(Missing::NotYet { retried: false }));
        assert_eq!(looked_up(&t, 0x300), Err(Missing::NotYet { retried: true }));
        // A refusal of an address no row names; one inside a row is still the refusal's.
        assert_eq!(looked_up(&t, 0x150), Err(Missing::Refused(Refused::NoCopy)));
        // Inside a row's length, past it, below every row, and nowhere.
        assert_eq!(looked_up(&t, 0x17f), Err(Missing::Inside));
        assert_eq!(looked_up(&t, 0x180), Err(Missing::Never));
        assert_eq!(looked_up(&t, 0x10), Err(Missing::Never));
        assert_eq!(looked_up(&t, 0xd_0000_0fff), Err(Missing::Inside));
        assert_eq!(looked_up(&t, 0xd_0000_1100), Err(Missing::Never));
        assert_eq!(looked_up(&LookupTable::default(), 0x100), Err(Missing::Never));
        // The bytes are 32 a row and 16 a refusal, written in order.
        assert_eq!(t.bytes(), 4 * 32 + 2 * 16);
        let mut words = vec![0u32; t.bytes() as usize / 4];
        // SAFETY: `bytes()` writable bytes, 4-aligned.
        unsafe { t.written(words.as_mut_ptr()) };
        assert_eq!(&words[..8], &t.rows[0]);
        assert_eq!(&words[4 * 8..4 * 8 + 4], &t.refused[0]);
    }

    /// The reference patches as `patch_instances` does, except that a record
    /// that can be hit and names none of ours becomes the veto's record.
    #[test]
    fn the_reference_patches_as_patch_instances_does() {
        let t = table();
        let src = [
            // No bottom level named.
            record(0x0800_0000, 0x0900_0003, 0),
            // Ours, that can be hit (its contribution replaced, flags kept).
            record(0x0800_0000, 0x0900_0003, 0x100),
            // Ours, mask 0.
            record(0x0000_0007, 0x0900_0003, 0x100),
            // Not yet, that can be hit; the same with a mask of 0.
            record(0x4000_0001, 0x0800_0002, 0x200),
            record(0x0000_0001, 0x0800_0002, 0x200),
            // Refused, inside and never, that can be hit.
            record(0x1000_0000, 0, 0x150),
            record(0x1000_0000, 0, 0x17f),
            record(0x1000_0000, 0, 0x9999),
        ];
        let veto = 0x9_0000_0000u64;
        let (out, words) = patched_reference(&src, &t, veto);
        // What patch_instances writes with the same answers.
        let mut bytes = Vec::new();
        for r in &src {
            // SAFETY: a plain record's 64 bytes.
            bytes.extend_from_slice(unsafe { std::slice::from_raw_parts((r as *const InstanceRecord).cast::<u8>(), INSTANCE_BYTES) });
        }
        let mut cpu = vec![record(0, 0, 0); src.len()];
        let patched = super::super::patch_instances(&bytes, &mut cpu, |s| looked_up(&t, s));
        for (n, (card, cpu)) in out.iter().zip(&cpu).enumerate() {
            let missing_active = src[n].structure != 0 && looked_up(&t, src[n].structure).is_err() && src[n].id_mask >> 24 != 0;
            if missing_active {
                assert_eq!(*card, veto_record(veto), "{n}");
                assert_eq!(cpu.structure, 0, "{n}");
            } else {
                assert_eq!(card, cpu, "{n}");
            }
        }
        // The counts are the patch's.
        assert_eq!((words[WRITTEN] as usize, words[INACTIVE], words[MISSING]), (patched.records, patched.inactive, patched.missing_active));
        for (i, &n) in patched.missing.iter().enumerate() {
            assert_eq!(words[BY + i], n, "cause {i}");
        }
        // And the contribution is ours, flags the title's.
        assert_eq!(out[1].contribution_flags, 0x0900_0005);
        assert_eq!(out[1].structure, 0x7_0000_1000);
        // The veto's record, as the veto is built.
        assert_eq!(out[3].id_mask, 0xFF00_0000);
        assert_eq!(out[3].structure, veto);
        // Mask 0 and missing: no bottom level, the title's contribution kept.
        assert_eq!((out[4].structure, out[4].contribution_flags), (0, 0x0800_0002));
    }

    /// A cell says whole, missing (by cause), short, not run, unread or
    /// unrecorded; a list that ran twice says what it says once.
    #[test]
    fn a_verdict_says_whole_missing_short_not_run_unread_or_unrecorded() {
        let mut cell = [0u32; CELL_WORDS];
        assert_eq!(verdict(100, &cell), Verdict::NotRun);
        // The card's counts: 100 records, 5 that cannot be hit.
        cell[WRITTEN] = 100;
        cell[INACTIVE] = 5;
        assert_eq!(verdict(100, &cell), Verdict::As(TopAs::Whole(100)));
        // Twice: 200 written, the same counts doubled.
        cell[WRITTEN] = 200;
        assert_eq!(verdict(100, &cell), Verdict::As(TopAs::Whole(100)));
        // Missing, by cause, once and twice.
        let never = Missing::Never.index();
        cell[MISSING] = 6;
        cell[BY + never] = 4;
        cell[BY + Missing::Inside.index()] = 2;
        let mut by = [0u32; MISSING_CAUSES];
        by[never] = 2;
        by[Missing::Inside.index()] = 1;
        assert_eq!(verdict(100, &cell), Verdict::As(TopAs::Missing(by)));
        cell[WRITTEN] = 100;
        by = [0; MISSING_CAUSES];
        by[never] = 4;
        by[Missing::Inside.index()] = 2;
        assert_eq!(verdict(100, &cell), Verdict::As(TopAs::Missing(by)));
        // A total that is no whole number of lists: a short read.
        cell[WRITTEN] = 150;
        assert_eq!(verdict(100, &cell), Verdict::As(TopAs::Veto(Refused::ShortRecords)));
        // The CPU's word wins: no copy, or the list not recorded.
        cell[UNREAD_WORD] = UNREAD_NO_COPY;
        assert_eq!(verdict(100, &cell), Verdict::Unread);
        cell[UNREAD_WORD] = UNREAD_UNRECORDED;
        assert_eq!(verdict(100, &cell), Verdict::Unrecorded);
        // No count of records: nothing ran.
        assert_eq!(verdict(0, &[0; CELL_WORDS]), Verdict::NotRun);
    }

    /// The pass compiles with the compiler the host uses for its own
    /// passes, and its root signature with it.
    #[cfg(windows)]
    #[test]
    fn the_patch_compiles() {
        use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
        use windows::Win32::Graphics::Direct3D::ID3DBlob;
        use windows::core::s;
        let source = card::source();
        let mut code: Option<ID3DBlob> = None;
        let mut errors: Option<ID3DBlob> = None;
        // SAFETY: the source and names live through the call; out pointers ours.
        let made = unsafe {
            D3DCompile(source.as_ptr().cast(), source.len(), s!("records"), None, None, s!("main"), s!("cs_5_1"), 0, 0, &mut code, Some(&mut errors))
        };
        let said = errors.map_or_else(String::new, |e| {
            // SAFETY: the blob's own bytes.
            String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(e.GetBufferPointer().cast::<u8>(), e.GetBufferSize()) }).into_owned()
        });
        assert!(made.is_ok(), "{said}");
        // SAFETY: a blob the compiler gave.
        assert!(code.is_some_and(|c| unsafe { c.GetBufferSize() } > 0));
    }

    /// On the card, the pass writes what its reference does: records over
    /// two garbage-filled copies (the first run's page at the very end of
    /// its buffer, a record that lies over both, the last run bound to
    /// itself), a table with every status, read back and compared with the
    /// reference, the records and the verdict's words. Passes over a PC
    /// without a Direct3D 12 card.
    #[cfg(windows)]
    #[test]
    fn the_patch_on_the_card_writes_what_its_reference_does() {
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
        use windows::core::Interface;

        // 20 records from 16 bytes past a record boundary, over the end of
        // page 5 and the start of page 6 of 4 KiB pages.
        let at = 5 * P + P - 432;
        let count = 20u32;
        // Addresses the records name: every status, with high dwords.
        let named = [0u64, 0x100, 0x100, 0x200, 0x300, 0x150, 0x17f, 0x9999, 0xd_0000_0100, 0xd_0000_0200, 0xd_0000_0fff, 0xd_0000_1000];
        let src: Vec<InstanceRecord> = (0..count as usize)
            .map(|n| {
                let mask = if n % 3 == 2 { 0x0000_0001 } else { 0x0800_0000 | n as u32 };
                record(mask, 0x0900_0000 | n as u32, named[n % named.len()])
            })
            .collect();
        let t = table();
        let veto = 0x9_0000_0000u64;
        let (expected, words) = patched_reference(&src, &t, veto);
        let named_bits = named_reference(&src, &t);
        // Two copies of 16 KiB: the first run's page at the end of the first.
        const COPY: usize = 16384;
        let (first_page, second_page) = (COPY as u64 - P, 0x400u64);
        let pages = vec![page(1, first_page), page(2, second_page)];
        let runs = runs(at, count, P, pages, |&c| u64::from(c)).unwrap();
        assert_eq!(runs.len(), 2);
        let mut one = vec![0xABu8; COPY];
        let mut two = vec![0xCDu8; COPY];
        // The records' bytes: the first run's in copy 1, the rest in copy 2.
        let mut bytes = Vec::new();
        for r in &src {
            // SAFETY: a plain record's 64 bytes.
            bytes.extend_from_slice(unsafe { std::slice::from_raw_parts((r as *const InstanceRecord).cast::<u8>(), INSTANCE_BYTES) });
        }
        let split = (runs[0].to - runs[0].from) as usize;
        one[runs[0].at as usize..runs[0].at as usize + split].copy_from_slice(&bytes[..split]);
        two[runs[1].at as usize..runs[1].at as usize + bytes.len() - split].copy_from_slice(&bytes[split..]);

        // Byte offsets in the one upload buffer, and what the cards hold.
        let table_at = 2 * COPY;
        let table_bytes = t.bytes() as usize;
        let upload_bytes = table_at + table_bytes.next_multiple_of(256);
        const OUT: usize = 4096;
        const CELL: usize = CELL_WORDS * 4;

        // SAFETY: a device, buffers, one list recorded, run and waited for,
        // all of our own; mapped bytes written and read within their sizes.
        unsafe {
            let mut device: Option<ID3D12Device> = None;
            if D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).is_err() {
                return;
            }
            let device = device.unwrap();
            let (root, pso) = card::compiled(&device).unwrap();
            let buffer = |kind: D3D12_HEAP_TYPE, bytes: usize, state: D3D12_RESOURCE_STATES, uav: bool| -> ID3D12Resource {
                let desc = D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: bytes as u64,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    Flags: if uav { D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS } else { D3D12_RESOURCE_FLAG_NONE },
                    ..Default::default()
                };
                let mut made: Option<ID3D12Resource> = None;
                device
                    .CreateCommittedResource(&D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() }, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made)
                    .unwrap();
                made.unwrap()
            };
            let mapped = |b: &ID3D12Resource| {
                let mut data = std::ptr::null_mut();
                b.Map(0, None, Some(&mut data)).unwrap();
                data.cast::<u8>()
            };
            // The upload: both copies, then the table.
            let upload = buffer(D3D12_HEAP_TYPE_UPLOAD, upload_bytes, D3D12_RESOURCE_STATE_GENERIC_READ, false);
            let up = mapped(&upload);
            std::ptr::copy_nonoverlapping(one.as_ptr(), up, COPY);
            std::ptr::copy_nonoverlapping(two.as_ptr(), up.add(COPY), COPY);
            t.written(up.add(table_at).cast::<u32>());
            let cards = [COPY, COPY, OUT, CELL].map(|bytes| buffer(D3D12_HEAP_TYPE_DEFAULT, bytes, D3D12_RESOURCE_STATE_COPY_DEST, true));
            // The records' room starts as garbage, the cell as zeros.
            let garbage = buffer(D3D12_HEAP_TYPE_UPLOAD, OUT + CELL, D3D12_RESOURCE_STATE_GENERIC_READ, false);
            let g = mapped(&garbage);
            std::ptr::write_bytes(g, 0x5A, OUT);
            std::ptr::write_bytes(g.add(OUT), 0, CELL);
            let back = buffer(D3D12_HEAP_TYPE_READBACK, OUT + CELL, D3D12_RESOURCE_STATE_COPY_DEST, false);
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }).unwrap();
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
            let state = |b: &ID3D12Resource, from: D3D12_RESOURCE_STATES, to: D3D12_RESOURCE_STATES| D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                        pResource: std::mem::transmute_copy(b),
                        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                        StateBefore: from,
                        StateAfter: to,
                    }),
                },
                ..Default::default()
            };
            list.CopyBufferRegion(&cards[0], 0, &upload, 0, COPY as u64);
            list.CopyBufferRegion(&cards[1], 0, &upload, COPY as u64, COPY as u64);
            list.CopyBufferRegion(&cards[2], 0, &garbage, 0, OUT as u64);
            list.CopyBufferRegion(&cards[3], 0, &garbage, OUT as u64, CELL as u64);
            for card in &cards {
                list.ResourceBarrier(&[state(card, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
            }
            let [a, b, out, cell] = cards.each_ref().map(|c| c.GetGPUVirtualAddress());
            let binds = card::Binds {
                at,
                count,
                instances: out,
                table: upload.GetGPUVirtualAddress() + table_at as u64,
                rows: t.rows.len() as u32,
                refused: t.refused.len() as u32,
                verdict: cell,
                veto_bottom: veto,
            };
            card::dispatched(&list, (&root, &pso), &binds, &runs, |&c: &u32| if c == 1 { a } else { b });
            list.ResourceBarrier(&[state(&cards[2], D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            list.ResourceBarrier(&[state(&cards[3], D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            list.CopyBufferRegion(&back, 0, &cards[2], 0, OUT as u64);
            list.CopyBufferRegion(&back, OUT as u64, &cards[3], 0, CELL as u64);
            list.Close().unwrap();
            queue.ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>().unwrap())]);
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            queue.Signal(&fence, 1).unwrap();
            // (No event: returns once the card has done it.)
            fence.SetEventOnCompletion(1, HANDLE::default()).unwrap();
            let read = mapped(&back);
            // The records, the room past them untouched, and the cell.
            let out_bytes = std::slice::from_raw_parts(read, OUT);
            let cell_words = std::slice::from_raw_parts(read.add(OUT).cast::<u32>(), CELL / 4);
            for (n, want) in expected.iter().enumerate() {
                let got = out_bytes.as_ptr().add(n * INSTANCE_BYTES).cast::<InstanceRecord>().read_unaligned();
                assert_eq!(&got, want, "record {n}");
            }
            assert!(out_bytes[expected.len() * INSTANCE_BYTES..].iter().all(|&b| b == 0x5A), "past the records");
            assert_eq!(&cell_words[..VERDICT_WORDS], &words[..]);
            assert!(cell_words[VERDICT_WORDS..NAMED_AT].iter().all(|&w| w == 0), "past the counts");
            // The rows the records named, as the reference says.
            assert_eq!(&cell_words[NAMED_AT..], &named_bits[..], "the rows named");
        }
    }
}
