//! The card's own time for single calls of the title's, recorded into its
//! lists (`VICTORY_BVH_STATS=1`, asked for by the builder's interposer in
//! victory-hle). Two timestamps go into the host list of a title list, one
//! before the call and one after it, through `crate::list::external`, so
//! `VICTORY_THIN=1` keeps their order with the title's own calls. The
//! dispatches that walk the structures are stamped the same way where they are
//! recorded (`crate::draw`, [`stamp_here`]): there the host list is in hand
//! and the place in it is the dispatch's own.
//!
//! Where the bytes are: a pair is resolved right after its second stamp into
//! one read-back buffer, which is mapped once. That is 16 bytes a pair, card
//! to PC memory, and nothing else moves. The title never reads them; we do,
//! when a pair is reused and at the periodic line. Everything is on the one
//! direct queue, so the card's frequency is the host queue's.
//!
//! A pair is read when it is reused or at the line, whichever comes first.
//! The line's numbers are of calls recorded at least [`AGE`] frames before,
//! since a list runs up to three frames after the title records it. Work the
//! card has recorded before a call and still runs when the first stamp is
//! written counts in that call: each kind is therefore an upper bound.

use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering::{Acquire, Relaxed, Release}};

use windows::Win32::Graphics::Direct3D12::*;

use super::{Host, HostList, host};

/// Kinds of call that are told apart in the sums.
pub const CALL_STAMP_KINDS: usize = 8;
/// The kind of a dispatch that walks the structures (the title's ray tracing
/// itself, not the builder's calls, which the interposer numbers from 0):
/// stamped by this crate where the dispatch is recorded ([`stamp_here`]).
pub const CALL_STAMP_TRACE: usize = 7;
const _: () = assert!(CALL_STAMP_TRACE < CALL_STAMP_KINDS);
/// Pairs of stamps kept before the oldest are read and used again (about
/// twenty frames of calls at 200 a frame, an estimate).
const PAIRS: usize = 4096;
/// A pair that is not in use.
const NONE: u8 = u8::MAX;
/// Frames after which a pair's list has run (lists land at most three late).
const AGE: u64 = 8;

/// The query heap and the read-back memory of all the pairs.
struct Ring {
    heap: ID3D12QueryHeap,
    back: ID3D12Resource,
    /// The mapping of `back`, two words a pair.
    data: usize,
    ticks_per_ms: f64,
}

// SAFETY: free-threaded objects; a pair of the mapping is read only by whoever swaps its kind out.
unsafe impl Send for Ring {}
// SAFETY: as above.
unsafe impl Sync for Ring {}

static RING: OnceLock<Option<Ring>> = OnceLock::new();
/// The next pair to hand out.
static NEXT: AtomicUsize = AtomicUsize::new(0);
/// By pair: the kind of its call (`NONE` once read), and the frame it was recorded in.
static KIND_AT: [AtomicU8; PAIRS] = [const { AtomicU8::new(NONE) }; PAIRS];
static FRAME_AT: [AtomicU64; PAIRS] = [const { AtomicU64::new(0) }; PAIRS];
/// By kind since the last look: card ticks and pairs read.
static TICKS: [AtomicU64; CALL_STAMP_KINDS] = [const { AtomicU64::new(0) }; CALL_STAMP_KINDS];
static READ: [AtomicU64; CALL_STAMP_KINDS] = [const { AtomicU64::new(0) }; CALL_STAMP_KINDS];
/// Pairs read that the card had not written (or in nonsense order).
static LOST: AtomicU64 = AtomicU64::new(0);

/// The first stamp of a call is in its list; give it back to
/// [`call_stamp_end`] once the call is recorded.
#[must_use]
pub struct CallStamp(usize);

/// What the pairs read since the last look add up to, by kind.
#[derive(Default, Debug)]
pub struct CallStampSums {
    /// Card milliseconds.
    pub ms: [f64; CALL_STAMP_KINDS],
    /// Pairs read.
    pub read: [u64; CALL_STAMP_KINDS],
    /// Pairs that were not written.
    pub lost: u64,
}

impl Host {
    /// One query heap and one read-back buffer for [`PAIRS`] pairs. Made
    /// once, on the first stamped call, so this one small creation happens on
    /// the title's thread.
    fn make_call_stamps(&self) -> windows::core::Result<Ring> {
        // SAFETY: plain object creation and one mapping that stays; zeroed before any list can write it.
        unsafe {
            let mut heap: Option<ID3D12QueryHeap> = None;
            self.device.CreateQueryHeap(
                &D3D12_QUERY_HEAP_DESC {
                    Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                    Count: 2 * PAIRS as u32,
                    NodeMask: 0,
                },
                &mut heap,
            )?;
            let heap = heap.ok_or_else(windows::core::Error::empty)?;
            let back = self.read_back_buffer(16 * PAIRS as u64).ok_or_else(windows::core::Error::empty)?;
            let mut data = std::ptr::null_mut();
            back.Map(0, None, Some(&mut data))?;
            if data.is_null() {
                return Err(windows::core::Error::empty());
            }
            std::ptr::write_bytes(data.cast::<u8>(), 0, 16 * PAIRS);
            Ok(Ring {
                heap,
                back,
                data: data as usize,
                ticks_per_ms: self.queue.GetTimestampFrequency()? as f64 / 1000.0,
            })
        }
    }
}

fn ring() -> Option<&'static Ring> {
    if let Some(made) = RING.get() {
        return made.as_ref();
    }
    // (No host yet is asked again by the next call; only a failed creation is kept.)
    let host = host()?;
    RING.get_or_init(|| {
        host.make_call_stamps()
            .inspect_err(|e| tracing::warn!(error = %e, "ray tracing: no timestamps around the builder's calls"))
            .ok()
    })
    .as_ref()
}

/// The ticks from `start` to `end`, if the card wrote both and in order.
fn pair_ticks(start: u64, end: u64) -> Option<u64> {
    if start == 0 || end < start {
        return None;
    }
    Some(end - start)
}

/// Whether a pair recorded in frame `taken` is old enough to be read at `now`.
fn old_enough(taken: u64, now: u64) -> bool {
    now >= taken.saturating_add(AGE)
}

/// Reads pair `at` and clears it; the swap of its kind makes the read
/// exclusive, so two threads never count one pair twice.
fn take(ring: &Ring, at: usize) {
    let kind = KIND_AT[at].swap(NONE, Acquire);
    // SAFETY: inside the mapping (`at < PAIRS`); the card writes whole words, and only the one who swapped the kind out reads or clears them.
    let (start, end) = unsafe {
        let p = (ring.data as *mut u64).add(2 * at);
        let read = (p.read_volatile(), p.add(1).read_volatile());
        p.write_volatile(0);
        p.add(1).write_volatile(0);
        read
    };
    let kind = usize::from(kind);
    if kind >= CALL_STAMP_KINDS {
        return;
    }
    match pair_ticks(start, end) {
        Some(ticks) => {
            TICKS[kind].fetch_add(ticks, Relaxed);
            READ[kind].fetch_add(1, Relaxed);
        }
        None => {
            LOST.fetch_add(1, Relaxed);
        }
    }
}

/// `VICTORY_BVH_STATS=1` with `VICTORY_RT_NATIVE=1` (off; read once), for the
/// stamps this crate records itself ([`stamp_here`]). The interposer in
/// victory-hle reads the same two for its own stamps and for the line that
/// takes the sums; this crate cannot ask it, and without the second variable
/// nobody would read what is stamped here.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        ["VICTORY_BVH_STATS", "VICTORY_RT_NATIVE"].iter().all(|name| std::env::var_os(name).is_some_and(|v| v == "1"))
    })
}

/// Takes the next pair for a call of `kind`, recorded in this frame. None if
/// the timestamps cannot be had (no such kind, no heap).
fn pair_for(kind: usize) -> Option<usize> {
    if kind >= CALL_STAMP_KINDS {
        return None;
    }
    let ring = ring()?;
    let at = NEXT.fetch_add(1, Relaxed) % PAIRS;
    // (The pair's last user is long done, or its numbers are lost.)
    take(ring, at);
    FRAME_AT[at].store(crate::frame::current(), Relaxed);
    // (Release: whoever sees the kind sees this frame, not the pair's last one.)
    KIND_AT[at].store(kind as u8, Release);
    Some(at)
}

/// The first stamp of pair `at`, at this place of `host`'s calls.
fn first_stamp(host: &HostList, at: usize) {
    // (The heap is read here, so a closure that calls this carries only the pair.)
    let Some(ring) = RING.get().and_then(Option::as_ref) else {
        return;
    };
    if at >= PAIRS {
        return;
    }
    // SAFETY: a heap of ours with 2 * PAIRS slots, on a list being recorded.
    unsafe { host.list.EndQuery(&ring.heap, D3D12_QUERY_TYPE_TIMESTAMP, 2 * at as u32) };
}

/// The second stamp of pair `at`, and the pair resolved into the read-back
/// memory: 16 bytes, card to PC memory, when `host` runs.
fn second_stamp(host: &HostList, at: usize) {
    let Some(ring) = RING.get().and_then(Option::as_ref) else {
        return;
    };
    if at >= PAIRS {
        return;
    }
    // SAFETY: the heap and the read-back buffer are ours and live for the run; the pair's two slots and 16 bytes are inside them.
    unsafe {
        host.list.EndQuery(&ring.heap, D3D12_QUERY_TYPE_TIMESTAMP, 2 * at as u32 + 1);
        host.list.ResolveQueryData(&ring.heap, D3D12_QUERY_TYPE_TIMESTAMP, 2 * at as u32, 2, &ring.back, 16 * at as u64);
    }
}

/// Records the first stamp of a call of `kind` into the host list that
/// records title list `list`, at this place of its calls. None if the
/// timestamps cannot be had (no list, no kind, no heap); the call is then
/// not measured. Called on the title's recording thread.
pub fn call_stamp_begin(list: *const c_void, kind: usize) -> Option<CallStamp> {
    if list.is_null() {
        return None;
    }
    let at = pair_for(kind)?;
    let asked = crate::list::external(
        list.cast(),
        Box::new(move |host| {
            first_stamp(host, at);
            // (Nothing of the title's state changed: no replay.)
            false
        }),
    );
    if !asked {
        KIND_AT[at].store(NONE, Relaxed);
        return None;
    }
    Some(CallStamp(at))
}

/// Records the second stamp of the call that `stamp` began, and resolves the
/// pair into the read-back memory. Same list, called right after the call.
pub fn call_stamp_end(list: *const c_void, stamp: CallStamp) {
    let at = stamp.0;
    if list.is_null() || at >= PAIRS {
        return;
    }
    crate::list::external(
        list.cast(),
        Box::new(move |host| {
            second_stamp(host, at);
            false
        }),
    );
}

/// [`call_stamp_begin`] for a caller that is recording into the host list
/// itself (a dispatch in `crate::draw`): the first stamp of a call of `kind`
/// goes into `list` here, before what the caller records next. None if the
/// timestamps cannot be had; the call is then not measured. On whichever
/// thread records the host list (the title's, or with `VICTORY_THIN=1` one
/// that translates its calls), so the order with the list's other calls is
/// the caller's own.
pub(crate) fn stamp_here(list: &HostList, kind: usize) -> Option<CallStamp> {
    let at = pair_for(kind)?;
    first_stamp(list, at);
    Some(CallStamp(at))
}

/// [`call_stamp_end`] for the same caller: the second stamp of the call that
/// `stamp` began, right after what was recorded into `list` for it.
pub(crate) fn stamp_done(list: &HostList, stamp: CallStamp) {
    second_stamp(list, stamp.0);
}

/// What the pairs recorded at least [`AGE`] frames ago add up to since the
/// last call (milliseconds of card time and pairs read, by kind). Zeros
/// without a heap.
pub fn call_stamps_taken() -> CallStampSums {
    let mut sums = CallStampSums::default();
    let Some(ring) = RING.get().and_then(Option::as_ref) else {
        return sums;
    };
    let now = crate::frame::current();
    for at in 0..PAIRS {
        if KIND_AT[at].load(Acquire) != NONE && old_enough(FRAME_AT[at].load(Relaxed), now) {
            take(ring, at);
        }
    }
    for k in 0..CALL_STAMP_KINDS {
        sums.ms[k] = TICKS[k].swap(0, Relaxed) as f64 / ring.ticks_per_ms;
        sums.read[k] = READ[k].swap(0, Relaxed);
    }
    sums.lost = LOST.swap(0, Relaxed);
    sums
}

#[cfg(test)]
mod tests {
    use super::{AGE, CALL_STAMP_KINDS, CALL_STAMP_TRACE, old_enough, on, pair_for, pair_ticks};

    /// Without the switches nothing of ours is stamped, and a kind there is
    /// no sum for takes no pair (asked before the heap is, so no host is
    /// needed to say so); tracing is the last kind there is a sum for.
    #[test]
    fn nothing_is_stamped_without_the_switch_or_for_no_kind() {
        // (The test process has neither VICTORY_BVH_STATS nor VICTORY_RT_NATIVE.)
        assert!(!on());
        assert!(pair_for(CALL_STAMP_KINDS).is_none());
        assert!(pair_for(usize::MAX).is_none());
        assert_eq!(CALL_STAMP_TRACE, CALL_STAMP_KINDS - 1);
    }

    /// A pair counts only when the card wrote both stamps, in order.
    #[test]
    fn a_pair_counts_only_when_the_card_wrote_it() {
        assert_eq!(pair_ticks(0, 5), None);
        assert_eq!(pair_ticks(100, 90), None);
        assert_eq!(pair_ticks(100, 150), Some(50));
        assert_eq!(pair_ticks(100, 100), Some(0));
        assert!(!old_enough(10, 10 + AGE - 1));
        assert!(old_enough(10, 10 + AGE));
        assert!(!old_enough(u64::MAX, 5));
    }
}
