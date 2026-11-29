//! Programs of ours in place of the title's: the registry, how a container is
//! recognised against it, and the switches that choose between the two.
//!
//! This is the first step of the mechanism and holds no GPU work. A recognised
//! program is still translated and bound exactly as before; recognition only
//! marks its [`crate::pipeline::Shader`] with the entry's index so that later
//! steps (our code, the twin pipeline, the dispatch seam) can find it with one
//! `Option` read.
//!
//! `VICTORY_OURS=1` is the master. With it unset no container is looked at
//! here, no entry is counted and nothing else in this module runs. The
//! switch of one entry (`VICTORY_OURS_<NAME>`, in [`Entry::switch`]) is
//! `1` for ours in place, `check` for both on the same inputs, `turns` for
//! ours and the title's by turns, and anything else (or unset) for the
//! title's program.
//!
//! Recognition is by names and rules only, never by a container hash: the
//! tree does not hold hashes of the title's programs (AGENTS.md).

// until the first real entry and the dispatch seam exist, the variants, `pick` and `Pick` are used only by the tests
#![cfg_attr(not(test), allow(dead_code))]

mod code;
pub(crate) mod places;

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

/// How an entry finds its program in a container.
pub(crate) enum Recognise {
    /// The container carries this text anywhere (the same test `ambient::role` and `mirror::part` use). It is also what a container made from pieces is found by: such a container holds no names, so the book of earlier runs (`pipeline/known.rs`) notes which programs carry each of these.
    Name(&'static [u8]),
    /// A rule over the container's bytes, for a name that has siblings or variants (as `ambient::is_miss` tells one program from the two that share its prefix). `name` is the text every program the rule accepts starts from (a prefix of it, or the whole): the book of earlier runs notes which programs carry it. A container made from pieces holds no text, so it is found through the book: the book runs `rule` on the prefix of each container it keeps and notes the entries it accepted (`rule_bits`), and the name alone never finds it.
    Rule {
        name: &'static [u8],
        rule: fn(&[u8]) -> bool,
    },
}

/// One replacement in the registry.
pub(crate) struct Entry {
    /// The environment variable that chooses between ours and the title's for this entry, `VICTORY_OURS_` and the entry's name in capitals.
    pub(crate) switch: &'static str,
    /// The stage of the programs it replaces, as `Shader::stage` spells it.
    pub(crate) stage: &'static str,
    pub(crate) by: Recognise,
    /// The views and constants its code needs, and where the title's program finds them ([`places`]). Empty for an entry that needs none.
    pub(crate) slots: &'static [places::Slot],
}

impl Entry {
    /// The entry's name for logs: its switch without the prefix.
    pub(crate) fn name(&self) -> &'static str {
        self.switch
            .strip_prefix("VICTORY_OURS_")
            .unwrap_or(self.switch)
    }
}

/// The registry. Real entries are added here one file at a time, each with its slots, its code and its tests; none exists yet, so with the master on a run still recognises nothing. Tests have one entry of their own.
const ENTRIES: &[Entry] = &[
    #[cfg(test)]
    Entry {
        switch: "VICTORY_OURS_TEST_ENTRY",
        stage: "compute",
        by: Recognise::Rule {
            name: b"CS_OursTestProgram_",
            rule: test_entry_rule,
        },
        slots: &TEST_SLOTS,
    },
];

/// The test entry's slots: an image read and a same-sized image written, each the only entry of its kind in the program.
#[cfg(test)]
const TEST_SLOTS: [places::Slot; 2] = [
    places::Slot {
        name: "in",
        kind: places::Kind::Srv,
        shape: places::Shape::Tex2D,
        formats: &[],
        size: places::Size::Any,
        access: places::Access::Read,
        keeps: places::Keeps::Frame,
        at: places::At::Only,
    },
    places::Slot {
        name: "out",
        kind: places::Kind::Uav,
        shape: places::Shape::Tex2D,
        formats: &[],
        size: places::Size::SameAs(0),
        access: places::Access::Write,
        keeps: places::Keeps::Frame,
        at: places::At::Only,
    },
];

/// The test entry's program: `CS_OursTestProgram_`, eight hex digits and an underscore, so that `CS_OursTestProgram_Other` and the bare prefix are its siblings and not it.
#[cfg(test)]
fn test_entry_rule(container: &[u8]) -> bool {
    const NAME: &[u8] = b"CS_OursTestProgram_";
    container.windows(NAME.len() + 9).any(|w| {
        w.starts_with(NAME)
            && w[NAME.len()..NAME.len() + 8]
                .iter()
                .all(u8::is_ascii_hexdigit)
            && w[NAME.len() + 8] == b'_'
    })
}

/// The registry's size, for the tables that hold one value per entry.
const COUNT: usize = ENTRIES.len();

/// Whether `VICTORY_OURS=1`. This is the master switch: with it unset, [`known`] finds nothing, no container is scanned against the registry, no name is added to the book's index, and the layer behaves as it did before this module existed. (`1` only; `0` and anything else is off.) Read once from the environment, on whichever thread asks first, and fixed for the run: it is deliberately not read through `asked_for!`, which under `diagnostics` or `ab` follows `VICTORY_AB` live. What is decided once from it (a shader's entry at its container's first sight, the book's name list, a later root signature) would otherwise disagree with `pick` after a flip. The switches that flip while the title runs are the per-entry ones, through `hot::over` ([`mode_of`]).
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_OURS").is_some_and(|v| v == "1"))
}

/// Entry `index` of the registry, if there is one.
pub(crate) fn entry(index: u8) -> Option<&'static Entry> {
    ENTRIES.get(usize::from(index))
}

/// Whether `VICTORY_OURS_TABLES=1` (and the master is on): once per recognised container, at its first bind, one log line lists the entries its program reads (kind, root parameter and place, stride, and the view the title bound there: dimension, format, size), so that the slots of an entry can be written from an ordinary run, without a capture. Read once, on whichever thread asks first.
pub(crate) fn tables_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    enabled()
        && *ON.get_or_init(|| std::env::var_os("VICTORY_OURS_TABLES").is_some_and(|v| v == "1"))
}

/// How the entry's program is chosen, from its switch.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Mode {
    /// The title's program.
    Off,
    /// Ours in place of the title's.
    On,
    /// Both on the same inputs, the title's result kept (a later step).
    Check,
    /// Ours for [`TURN`] frames, then the title's for [`TURN`] frames, and so on.
    Turns,
}

/// The frames of each half of `turns`.
pub(crate) const TURN: u64 = 256;

/// A switch's value as a mode: `1`, `check` or `turns` (the last two in any case); unset, `0`, empty and every other value is [`Mode::Off`], so a typed-in guess never puts ours in place.
fn parse(value: Option<&str>) -> Mode {
    match value.map(str::trim) {
        Some("1") => Mode::On,
        Some(v) if v.eq_ignore_ascii_case("check") => Mode::Check,
        Some(v) if v.eq_ignore_ascii_case("turns") => Mode::Turns,
        _ => Mode::Off,
    }
}

/// Whether `turns` runs ours at frame number `frame`: the first [`TURN`] frames of every [`TURN`] * 2.
pub(crate) fn turns_in_place(frame: u64) -> bool {
    (frame / TURN).is_multiple_of(2)
}

/// What the environment said for each entry, read once. The file of `VICTORY_HOT_AB` is looked at on every ask ([`mode_of`]).
static FROM_ENVIRONMENT: [OnceLock<Mode>; COUNT] = [const { OnceLock::new() }; COUNT];

/// The mode of entry `index` now. `VICTORY_HOT_AB`'s file (`crate::hot::over`, one atomic load when it is not in use) wins, so a run can flip an entry while the title runs, in a release build; otherwise the environment's value, read once. Any thread; no allocation unless the file names the switch.
fn mode_of(index: usize) -> Mode {
    let (Some(entry), Some(cached)) = (ENTRIES.get(index), FROM_ENVIRONMENT.get(index)) else {
        return Mode::Off;
    };
    if let Some(value) = crate::hot::over(entry.switch) {
        return parse(Some(&value));
    }
    *cached.get_or_init(|| parse(std::env::var(entry.switch).ok().as_deref()))
}

/// How many containers each entry recognised, since start.
static RECOGNISED: [AtomicU64; COUNT] = [const { AtomicU64::new(0) }; COUNT];

/// The entry among `entries` whose program `container` is, for a program of `stage`. The first entry that fits wins; an entry of another stage never does.
fn find(entries: &[Entry], stage: &str, container: &[u8]) -> Option<u8> {
    let index = entries.iter().position(|e| {
        e.stage == stage
            && match &e.by {
                Recognise::Name(name) => {
                    !name.is_empty() && container.windows(name.len()).any(|w| w == *name)
                }
                Recognise::Rule { rule, .. } => rule(container),
            }
    })?;
    u8::try_from(index).ok()
}

/// The registry index of the program in `container`, a program of `stage` ("compute", "pixel", ...), or None: not one of ours, or the master off. Called once per container, from `pipeline::shader_made`, on whichever thread first sees the container (a recording thread, under the table's lock): it is a scan of the bytes per entry, like `ambient::role`, and nothing at all with the master off.
pub(crate) fn known(stage: &str, container: &[u8]) -> Option<u8> {
    if !enabled() {
        return None;
    }
    find(ENTRIES, stage, container)
}

/// The entry a container made from pieces is, which holds no text itself, found through the book of earlier runs: `has_name` is asked each [`Recognise::Name`] of `stage` in turn, and `has_rule` each [`Recognise::Rule`] of `stage` by its index (whether the book noted the rule accepting a container of the program, see [`rule_bits`]). Both consult the book and may wait for its index on the first ask, as every `Shader::has_name` does. Called once per such shader, from `Shader::ours_entry`. None with the master off, without asking.
pub(crate) fn known_in_book(
    stage: &str,
    mut has_name: impl FnMut(&[u8]) -> bool,
    mut has_rule: impl FnMut(u8) -> bool,
) -> Option<u8> {
    if !enabled() {
        return None;
    }
    in_book(ENTRIES, stage, &mut has_name, &mut has_rule)
}

fn in_book(
    entries: &[Entry],
    stage: &str,
    has_name: &mut dyn FnMut(&[u8]) -> bool,
    has_rule: &mut dyn FnMut(u8) -> bool,
) -> Option<u8> {
    let index = entries.iter().enumerate().position(|(i, e)| {
        e.stage == stage
            && match &e.by {
                Recognise::Name(name) => has_name(name),
                // an index past u8 cannot be an entry's (`find` has the same limit)
                Recognise::Rule { .. } => u8::try_from(i).is_ok_and(&mut *has_rule),
            }
    })?;
    u8::try_from(index).ok()
}

/// Bit i is set when entry i is a [`Recognise::Rule`] entry and its rule accepts `container` (registry entries 0 to 63). The book's index calls it on the prefix it reads of each kept container, so that a container made from pieces is found by the rule's verdict on a title container of its program and not by the bare name. 0 with the master off, without running a rule. Called on the index's builder thread.
pub(crate) fn rule_bits(container: &[u8]) -> u64 {
    if !enabled() {
        return 0;
    }
    rule_bits_of(ENTRIES, container)
}

fn rule_bits_of(entries: &[Entry], container: &[u8]) -> u64 {
    entries
        .iter()
        .take(u64::BITS as usize)
        .enumerate()
        .filter(|(_, e)| matches!(&e.by, Recognise::Rule { rule, .. } if rule(container)))
        .fold(0, |bits, (i, _)| bits | 1 << i)
}

/// A container was recognised as entry `index` (counted for the log line).
pub(crate) fn note_recognised(index: u8) {
    if let Some(count) = RECOGNISED.get(index as usize) {
        count.fetch_add(1, Relaxed);
    }
}

/// The names among `entries` that the book notes for a container made from pieces: an entry's name, and a rule entry's starting text.
fn names_of(entries: &[Entry]) -> Vec<&'static [u8]> {
    entries
        .iter()
        .filter_map(|e| match &e.by {
            Recognise::Name(name) | Recognise::Rule { name, .. } if !name.is_empty() => Some(*name),
            _ => None,
        })
        .collect()
}

/// The registry's names for the book's index (`pipeline/known.rs` adds them to the two it already notes). Empty with the master off, so the index is built as before.
pub(crate) fn names() -> Vec<&'static [u8]> {
    if !enabled() {
        return Vec::new();
    }
    names_of(ENTRIES)
}

/// An entry that is switched on, as the dispatch finds it.
pub(crate) struct Pick {
    pub(crate) entry: &'static Entry,
    pub(crate) mode: Mode,
}

impl Pick {
    /// Whether ours runs in place of the title's at frame `frame`. `check` runs the title's (the check itself is a later step's), `off` never.
    pub(crate) fn instead(&self, frame: u64) -> bool {
        match self.mode {
            Mode::On => true,
            Mode::Turns => turns_in_place(frame),
            Mode::Off | Mode::Check => false,
        }
    }
}

/// The entry a pipeline's shader was recognised as (`Shader::ours_entry`), if its switch is on. With the master unset this is one load and None; with it set, an entry whose switch is off or unset is None too. Any thread that records a dispatch.
pub(crate) fn pick(recognised: Option<u8>) -> Option<Pick> {
    let index = recognised?;
    if !enabled() {
        return None;
    }
    pick_in(ENTRIES, index, mode_of(index as usize))
}

fn pick_in(entries: &'static [Entry], index: u8, mode: Mode) -> Option<Pick> {
    let entry = entries.get(index as usize)?;
    (mode != Mode::Off).then_some(Pick { entry, mode })
}

/// What the line last said (the text of every entry's mode and count), so a quiet run does not repeat it. None before the first.
static LOGGED: Mutex<Option<String>> = Mutex::new(None);

/// Whether `now` differs from what the line last said, remembering it. A change of count or of mode (a switch flipped through `VICTORY_HOT_AB`) both count.
fn changed(last: &mut Option<String>, now: &str) -> bool {
    if last.as_deref() == Some(now) {
        return false;
    }
    *last = Some(now.to_owned());
    true
}

/// With the master on: one line saying how many containers each entry recognised and the mode of each, whenever a count or a mode has changed since the line before (and once at the first call). Called with the frame-rate line, from the thread that prints it; with the master off it is one load.
pub(crate) fn line() {
    if !enabled() {
        return;
    }
    let each: Vec<String> = ENTRIES
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let count = RECOGNISED.get(i).map_or(0, |c| c.load(Relaxed));
            let contract = places::summary(i);
            let contract = if contract.is_empty() {
                String::new()
            } else {
                format!(", {contract}")
            };
            format!(
                "{} {:?}: {} containers{contract}",
                e.name(),
                mode_of(i),
                count
            )
        })
        .collect();
    let each = each.join(", ");
    let mut last = LOGGED.lock().unwrap_or_else(|e| e.into_inner());
    if !changed(&mut last, &each) {
        return;
    }
    if ENTRIES.is_empty() {
        tracing::info!(
            "VICTORY_OURS=1: the registry of our programs has no entries yet, nothing is recognised"
        );
        return;
    }
    tracing::info!("our programs (VICTORY_OURS=1), containers recognised since start: {each}");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name_entries() -> &'static [Entry] {
        &[
            Entry {
                switch: "VICTORY_OURS_A",
                stage: "compute",
                by: Recognise::Name(b"CS_OursNamedA"),
                slots: &[],
            },
            Entry {
                switch: "VICTORY_OURS_B",
                stage: "pixel",
                by: Recognise::Name(b"PS_OursNamedB"),
                slots: &[],
            },
            Entry {
                switch: "VICTORY_OURS_EMPTY",
                stage: "compute",
                by: Recognise::Name(b""),
                slots: &[],
            },
        ]
    }

    #[test]
    fn names_are_found_and_not_found() {
        let e = name_entries();
        assert_eq!(find(e, "compute", b"..CS_OursNamedA\0.."), Some(0));
        assert_eq!(find(e, "pixel", b"x PS_OursNamedB y"), Some(1));
        // another stage is never the entry, whatever the bytes say
        assert_eq!(find(e, "pixel", b"..CS_OursNamedA.."), None);
        assert_eq!(find(e, "compute", b"..PS_OursNamedB.."), None);
        assert_eq!(find(e, "compute", b"CS_OursNamed"), None);
        // garbled input: empty, shorter than the name, and an entry with an empty name
        assert_eq!(find(e, "compute", b""), None);
        assert_eq!(find(e, "compute", b"CS_"), None);
        assert_eq!(find(e, "compute", b"nothing here"), None);
        assert_eq!(find(&[], "compute", b"CS_OursNamedA"), None);
    }

    #[test]
    fn siblings_are_told_apart_by_a_rule() {
        let e = ENTRIES;
        assert_eq!(
            find(e, "compute", b"..CS_OursTestProgram_0123abcd_Wrapped.."),
            Some(0)
        );
        assert_eq!(find(e, "compute", b"CS_OursTestProgram_ABCDEF01_"), Some(0));
        // the siblings: another word after the prefix, short or non-hex digits, no closing underscore, other case
        assert_eq!(
            find(e, "compute", b"..CS_OursTestProgram_Other_0123abcd_.."),
            None
        );
        assert_eq!(find(e, "compute", b"..CS_OursTestProgram_0123abc_.."), None);
        assert_eq!(
            find(e, "compute", b"..CS_OursTestProgram_0123abcg_.."),
            None
        );
        assert_eq!(find(e, "compute", b"..CS_OursTestProgram_0123abcd.."), None);
        assert_eq!(
            find(e, "compute", b"..cs_ourstestprogram_0123abcd_.."),
            None
        );
        assert_eq!(find(e, "compute", b"CS_OursTestProgram"), None);
        // a pixel program of the same bytes is not a compute entry
        assert_eq!(find(e, "pixel", b"CS_OursTestProgram_0123abcd_"), None);
    }

    #[test]
    fn the_master_unset_gives_none_for_every_container() {
        // the tests run without VICTORY_OURS, and the switch is read once per process
        if enabled() {
            return;
        }
        assert_eq!(known("compute", b"CS_OursTestProgram_0123abcd_"), None);
        assert_eq!(known("compute", b""), None);
        assert!(
            known_in_book(
                "compute",
                |_| panic!("asked with the master off"),
                |_| panic!("asked with the master off")
            )
            .is_none()
        );
        assert!(names().is_empty());
        assert!(pick(Some(0)).is_none());
        assert!(pick(None).is_none());
    }

    #[test]
    fn found_by_the_names_a_container_from_pieces_has() {
        let e = name_entries();
        let found = in_book(e, "compute", &mut |n| n == b"CS_OursNamedA", &mut |_| false);
        assert_eq!(found, Some(0));
        let found = in_book(e, "pixel", &mut |n| n == b"PS_OursNamedB", &mut |_| false);
        assert_eq!(found, Some(1));
        // a stage with no entry that carries the name finds none, and the other stage's names are not asked
        let mut asked = Vec::new();
        assert_eq!(
            in_book(
                e,
                "compute",
                &mut |n| {
                    asked.push(n.to_vec());
                    false
                },
                &mut |_| panic!("no rule entry in this registry")
            ),
            None
        );
        assert!(!asked.iter().any(|n| n == b"PS_OursNamedB"));
        // the bare name never finds a rule entry; only the book's verdict on the rule does
        assert_eq!(
            in_book(ENTRIES, "compute", &mut |_| true, &mut |_| false),
            None
        );
        assert_eq!(
            in_book(ENTRIES, "compute", &mut |_| false, &mut |_| true),
            Some(0)
        );
        // a rule of another stage is not asked
        assert_eq!(
            in_book(ENTRIES, "pixel", &mut |_| true, &mut |_| panic!(
                "wrong stage"
            )),
            None
        );
    }

    #[test]
    fn a_rule_entry_is_found_through_the_book_and_its_sibling_is_not() {
        // what the book's index notes for a container of the program, and for one of its sibling
        let ours = rule_bits_of(ENTRIES, b"..CS_OursTestProgram_0123abcd_Wrapped..");
        let sibling = rule_bits_of(ENTRIES, b"..CS_OursTestProgram_Other_0123abcd_..");
        assert_eq!(ours, 1);
        assert_eq!(sibling, 0);
        assert_eq!(rule_bits_of(ENTRIES, b""), 0);
        assert_eq!(rule_bits_of(&[], b"CS_OursTestProgram_0123abcd_"), 0);
        let bit = |bits: u64| move |i: u8| bits >> i & 1 != 0;
        assert_eq!(
            in_book(ENTRIES, "compute", &mut |_| false, &mut bit(ours)),
            Some(0)
        );
        assert_eq!(
            in_book(ENTRIES, "compute", &mut |_| false, &mut bit(sibling)),
            None
        );
        // the master is unset in the tests
        if !enabled() {
            assert_eq!(rule_bits(b"CS_OursTestProgram_0123abcd_"), 0);
        }
    }

    #[test]
    fn the_registry_names_for_the_book() {
        let names = names_of(name_entries());
        assert_eq!(names, [&b"CS_OursNamedA"[..], b"PS_OursNamedB"]);
        // a rule entry's starting text is noted too, so the book can find its program
        assert_eq!(names_of(ENTRIES), [&b"CS_OursTestProgram_"[..]]);
        assert!(names_of(&[]).is_empty());
    }

    #[test]
    fn the_line_is_printed_again_when_a_count_or_a_mode_changes() {
        let mut last = None;
        assert!(changed(&mut last, "A Off: 0 containers"));
        assert!(!changed(&mut last, "A Off: 0 containers"));
        // a count
        assert!(changed(&mut last, "A Off: 1 containers"));
        // a mode flipped with the count unchanged
        assert!(changed(&mut last, "A On: 1 containers"));
        assert!(!changed(&mut last, "A On: 1 containers"));
        // the empty registry's text is printed once too
        let mut last = None;
        assert!(changed(&mut last, ""));
        assert!(!changed(&mut last, ""));
    }

    #[test]
    fn switch_values_are_parsed() {
        assert_eq!(parse(None), Mode::Off);
        assert_eq!(parse(Some("")), Mode::Off);
        assert_eq!(parse(Some("0")), Mode::Off);
        assert_eq!(parse(Some("1")), Mode::On);
        assert_eq!(parse(Some(" 1 ")), Mode::On);
        assert_eq!(parse(Some("check")), Mode::Check);
        assert_eq!(parse(Some("CHECK")), Mode::Check);
        assert_eq!(parse(Some("turns")), Mode::Turns);
        assert_eq!(parse(Some("Turns")), Mode::Turns);
        // a guess never puts ours in place
        for v in ["true", "yes", "on", "2", "11", "checks", "turn", "-1"] {
            assert_eq!(parse(Some(v)), Mode::Off, "{v:?}");
        }
    }

    #[test]
    fn turns_run_ours_for_256_frames_then_the_titles() {
        assert!(turns_in_place(0));
        assert!(turns_in_place(TURN - 1));
        assert!(!turns_in_place(TURN));
        assert!(!turns_in_place(2 * TURN - 1));
        assert!(turns_in_place(2 * TURN));
        assert!(turns_in_place(2 * TURN + 5));
        assert!(!turns_in_place(3 * TURN + 5));
        // the largest frame number does not overflow
        let _ = turns_in_place(u64::MAX);
    }

    #[test]
    fn a_pick_is_in_place_by_its_mode() {
        let pick = |mode| pick_in(ENTRIES, 0, mode);
        assert!(pick(Mode::Off).is_none());
        assert!(
            pick_in(ENTRIES, 1, Mode::On).is_none(),
            "an index past the registry is none"
        );
        assert!(pick_in(ENTRIES, u8::MAX, Mode::On).is_none());
        assert_eq!(pick(Mode::On).unwrap().entry.name(), "TEST_ENTRY");
        assert!(pick(Mode::On).unwrap().instead(0));
        assert!(pick(Mode::On).unwrap().instead(TURN));
        // check runs the title's; turns follows the frame
        assert!(!pick(Mode::Check).unwrap().instead(0));
        assert!(pick(Mode::Turns).unwrap().instead(0));
        assert!(!pick(Mode::Turns).unwrap().instead(TURN));
    }

    #[test]
    fn an_unset_switch_reads_as_the_titles_and_an_unknown_entry_too() {
        assert_eq!(mode_of(0), Mode::Off);
        assert_eq!(mode_of(1), Mode::Off);
        assert_eq!(mode_of(usize::MAX), Mode::Off);
    }

    #[test]
    fn counts_ignore_an_unknown_entry() {
        let before = RECOGNISED[0].load(Relaxed);
        note_recognised(0);
        note_recognised(200);
        assert_eq!(RECOGNISED[0].load(Relaxed), before + 1);
    }
}
