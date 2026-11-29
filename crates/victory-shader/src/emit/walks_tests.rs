//! The walk recogniser ([`super::walks`]) on programs written here as instruction dwords, in
//! small: the two shapes the console driver's inline RayQuery compiles to, how they repeat
//! and nest in a program, and each way a program is refused. No title code: each program
//! only has the instructions the recogniser looks at, in the places it looks for them.
//!
//! One test (ignored unless asked for) runs the recogniser over shader containers saved from
//! the title's archive on this PC (`VICTORY_SHADER_SAVE`), and prints only counts.

// fixed-seed tables (structure::Fx): same names as std's, no random order
use crate::structure::Map as HashMap;

use super::walks::{self, Loops, Shape, Walks};
use crate::native::HwStage;
use crate::resource::BvhNodes;
use crate::structure::LaneExit;
use crate::{ir, resource, structure};

/// The register of the descriptor's first dword (`s[24:27]`).
const RSRC: u32 = 24;
/// The descriptor's dword 3 as the title sets it: a ray tracing structure, barycentrics returned.
const WORD3: u32 = 0x8900_03FF;

/// Instruction dwords with branches to labels, resolved at the end.
#[derive(Default)]
pub(super) struct Asm {
    w: Vec<u32>,
    labels: HashMap<&'static str, usize>,
    /// (the branch's dword, its label)
    fixups: Vec<(usize, &'static str)>,
}

impl Asm {
    pub(super) fn put(&mut self, words: &[u32]) -> &mut Self {
        self.w.extend_from_slice(words);
        self
    }

    /// The next instruction's place is `l`.
    pub(super) fn label(&mut self, l: &'static str) -> &mut Self {
        self.labels.insert(l, self.w.len());
        self
    }

    /// A branch (`s_branch` 0x2, `s_cbranch_scc1` 0x5, `s_cbranch_execnz` 0x9) to `l`.
    pub(super) fn branch(&mut self, op: u32, l: &'static str) -> &mut Self {
        self.fixups.push((self.w.len(), l));
        self.w.push(0xBF80_0000 | op << 16);
        self
    }

    /// The code, ending with `s_endpgm`, its branches resolved.
    pub(super) fn code(&mut self) -> Vec<u8> {
        self.w.push(0xBF81_0000);
        for &(at, l) in &self.fixups {
            // (in dwords from the instruction after the branch)
            let rel = self.labels[l] as i64 - (at as i64 + 1);
            self.w[at] |= u32::from(rel as i16 as u16);
        }
        self.w.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    /// [`Asm::code`] built for a wave of 32.
    pub(super) fn program(&mut self) -> ir::Program {
        ir::build(&self.code(), false, 64).expect("ir::build")
    }
}

/// The descriptor of title memory as the title makes it: the whole address space, boxes
/// sorted (dword 1, `sort`), `word3`.
fn descriptor(a: &mut Asm, sort: bool, word3: u32) {
    a.put(&[0xBE98_0380]); // s_mov_b32 s24, 0
    if sort {
        a.put(&[0xBE99_0B81]); // s_brev_b32 s25, 1
    } else {
        a.put(&[0xBE99_0380]); // s_mov_b32 s25, 0
    }
    a.put(&[0xBE9A_03C1, 0xBE9B_03FF, word3]); // s_mov_b32 s26, -1; s_mov_b32 s27, word3
}

/// `image_bvh64_intersect_ray v[vdata:vdata+3], [v1 .. v12], s[24:27]`.
fn bvh64(a: &mut Asm, vdata: u32) {
    a.put(&[0xF19C_9F07, 0x0000_0001 | vdata << 8 | (RSRC >> 2) << 16, 0x0504_0302, 0x0908_0706, 0x000C_0B0A]);
}

/// `image_bvh_intersect_ray v[vdata:vdata+3], [v1, v3 .. v12], s[24:27]`.
fn bvh32(a: &mut Asm, vdata: u32) {
    a.put(&[0xF198_9F07, 0x0000_0001 | vdata << 8 | (RSRC >> 2) << 16, 0x0605_0403, 0x0A09_0807, 0x0000_0C0B]);
}

/// `ds_write_b32 v[addr], v[data] offset:offset`.
fn ds_write(a: &mut Asm, addr: u32, data: u32, offset: u32) {
    a.put(&[0xD834_0000 | offset, data << 8 | addr]);
}

/// `ds_write2_b32 v[addr], v[d0], v[d1] offset1:1`.
fn ds_write2(a: &mut Asm, addr: u32, d0: u32, d1: u32) {
    a.put(&[0xD838_0100, d1 << 16 | d0 << 8 | addr]);
}

/// `ds_read2_b32 v[vdst:vdst+1], v[addr] offset1:1`.
fn ds_read2(a: &mut Asm, vdst: u32, addr: u32) {
    a.put(&[0xD8DC_0100, vdst << 24 | addr]);
}

/// `ds_wrxchg_rtn_b32 v[vdst], v[addr], v[data]`: the pop of a lane's stack.
fn ds_pop(a: &mut Asm, vdst: u32, addr: u32, data: u32) {
    a.put(&[0xD8B4_0000, vdst << 24 | data << 8 | addr]);
}

/// The end of a loop each lane leaves on its own once `v[node]` is -1 (no node left), its
/// lanes gathered in `s[done]`: back to `head` while some lane walks on.
fn lane_latch(a: &mut Asm, node: u32, done: u32, head: &'static str) {
    a.put(&[
        0x7D84_00C1 | node << 9,                  // v_cmp_eq_u32 vcc_lo, -1, v[node]
        0x8800_006A | done << 16 | done << 8,     // s_or_b32 s[done], vcc_lo, s[done]
        0x8A7E_007E | done << 8,                  // s_andn2_b32 exec_lo, exec_lo, s[done]
    ]);
    a.branch(0x9, head); // s_cbranch_execnz head
    a.put(&[0x887E_007E | done << 8]); // s_or_b32 exec_lo, exec_lo, s[done]
}

/// What a lane walk is made of.
#[derive(Clone, Copy)]
pub(super) struct Lane {
    pub(super) wide: bool,
    pub(super) sort: bool,
    pub(super) word3: u32,
    pub(super) pop: bool,
    pub(super) push: bool,
}

pub(super) const LANE: Lane = Lane { wide: true, sort: true, word3: WORD3, pop: true, push: true };

/// A lane walk: the descriptor, a stack pointer, then a loop of one node test, the pushes of
/// two children and the pop of the next node into v1, which the lane leaves at no node.
pub(super) fn lane_walk(a: &mut Asm, l: Lane, head: &'static str) {
    descriptor(a, l.sort, l.word3);
    a.put(&[0xBE82_0380, 0x7E28_0280]); // s_mov_b32 s2, 0; v_mov_b32 v20, 0
    a.label(head);
    if l.wide { bvh64(a, 13) } else { bvh32(a, 13) }
    if l.push {
        ds_write(a, 20, 13, 0);
        ds_write(a, 20, 14, 0x80);
    }
    if l.pop {
        ds_pop(a, 1, 20, 15);
    }
    lane_latch(a, 1, 2, head);
}

/// What a wave walk is made of.
#[derive(Clone, Copy)]
pub(super) struct Wave {
    push: bool,
    pop: bool,
    lane_pop: bool,
}

pub(super) const WAVE: Wave = Wave { push: true, pop: true, lane_pop: true };

/// A wave walk: a loop of the top level's node test with the wave's stack (pushes of pairs, a
/// pop of a pair into v21), holding a loop of a bottom level's node test with a lane's stack
/// (the pop into v1).
pub(super) fn wave_walk(a: &mut Asm, w: Wave) {
    descriptor(a, true, WORD3);
    a.put(&[0xBE82_0380, 0x7E28_0280]); // s_mov_b32 s2, 0; v_mov_b32 v20, 0
    a.label("top");
    bvh32(a, 13);
    if w.push {
        ds_write2(a, 20, 13, 14);
    }
    if w.pop {
        ds_read2(a, 21, 20);
    }
    a.put(&[0xBE83_0380]); // s_mov_b32 s3, 0
    a.label("bottom");
    bvh32(a, 30);
    if w.lane_pop {
        ds_pop(a, 1, 20, 30);
    }
    lane_latch(a, 1, 3, "bottom");
    lane_latch(a, 21, 2, "top");
}

/// The node tests of `p` and where their nodes are, as the lowering gets them.
fn sites(p: &ir::Program) -> Vec<(resource::Site, BvhNodes)> {
    let st = structure::structure(p).expect("structure");
    resource::track(p, &[], HwStage::Cs, Some(&st)).expect("resource::track").bvh
}

fn found(p: &ir::Program) -> Result<Walks, &'static str> {
    let st = structure::structure(p).expect("structure");
    walks::walks(p, &st, &sites(p))
}

/// The block that holds the instruction named `name`, the `n`th of them.
fn block_of(p: &ir::Program, name: &str, n: usize) -> usize {
    p.blocks
        .iter()
        .enumerate()
        .flat_map(|(b, blk)| blk.insts.iter().map(move |i| (b, i)))
        .filter(|(_, i)| i.name() == name)
        .nth(n)
        .map(|(b, _)| b)
        .unwrap_or_else(|| panic!("{name} #{n}"))
}

#[test]
fn the_programs_hold_what_they_are_written_with() {
    // (the encodings above decode as the instructions they say)
    let mut a = Asm::default();
    lane_walk(&mut a, LANE, "head");
    wave_walk(&mut a, WAVE);
    let p = a.program();
    let names: Vec<&str> = p.blocks.iter().flat_map(|b| &b.insts).map(|i| i.name()).collect();
    for n in [
        "image_bvh64_intersect_ray",
        "image_bvh_intersect_ray",
        "ds_write_b32",
        "ds_write2_b32",
        "ds_read2_b32",
        "ds_wrxchg_rtn_b32",
        "v_cmp_eq_u32",
        "s_or_b32",
        "s_andn2_b32",
        "s_cbranch_execnz",
        "s_brev_b32",
    ] {
        assert!(names.contains(&n), "{n} in {names:?}");
    }
    let s = sites(&p);
    assert_eq!(s.len(), 3);
    assert!(s.iter().all(|&(_, n)| n == BvhNodes::Memory { word1: crate::bvh::BOX_SORT, word3: WORD3 }));
}

#[test]
fn a_lane_walk_is_one_nest_reset_where_it_is_entered() {
    let mut a = Asm::default();
    lane_walk(&mut a, LANE, "head");
    let p = a.program();
    let w = found(&p).expect("a lane walk");
    assert_eq!(w.counts(), (1, 0));
    let site = sites(&p)[0].0;
    let nest = &w.nests[0];
    assert_eq!(nest.shape, Shape::Lane { site });
    assert_eq!(w.nest_of[&site], 0);
    assert_eq!(nest.header, site.0);
    // (entered from the block before it, which sets the descriptor and the stack)
    let st = structure::structure(&p).unwrap();
    assert_eq!(nest.resets.len(), 1);
    assert!(matches!(st.exits[nest.resets[0]], LaneExit::Jump(h) if h == nest.header)
        || matches!(st.exits[nest.resets[0]], LaneExit::Branch { taken, not_taken, .. } if taken == nest.header || not_taken == nest.header));
    assert!(!nest.blocks.contains(&nest.resets[0]));
    assert!(nest.blocks.contains(&block_of(&p, "ds_wrxchg_rtn_b32", 0)));
}

#[test]
fn a_wave_walk_is_one_nest_of_its_two_node_tests() {
    let mut a = Asm::default();
    wave_walk(&mut a, WAVE);
    let p = a.program();
    let w = found(&p).expect("a wave walk");
    assert_eq!(w.counts(), (0, 1));
    let s = sites(&p);
    let (top, bottom) = (s[0].0, s[1].0);
    let nest = &w.nests[0];
    assert_eq!(nest.shape, Shape::Wave { top, bottom });
    assert_eq!((w.nest_of[&top], w.nest_of[&bottom]), (0, 0));
    assert_eq!(nest.header, top.0);
    // (the bottom level's loop is inside the walk: entering it starts no new walk)
    assert!(nest.blocks.contains(&bottom.0));
    assert!(!nest.resets.iter().any(|r| nest.blocks.contains(r)));
}

#[test]
fn two_lane_walks_one_after_the_other_are_two_nests() {
    let mut a = Asm::default();
    lane_walk(&mut a, LANE, "first");
    lane_walk(&mut a, LANE, "second");
    let p = a.program();
    let w = found(&p).expect("two lane walks");
    assert_eq!(w.counts(), (2, 0));
    let s = sites(&p);
    assert_eq!((w.nest_of[&s[0].0], w.nest_of[&s[1].0]), (0, 1));
    // (the second is entered from where the first was left)
    assert!(w.nests[0].header < w.nests[1].header);
    assert!(w.nests[1].resets.iter().all(|r| !w.nests[0].blocks.contains(r)));
}

#[test]
fn a_lane_walk_in_a_loop_of_samples_is_reset_in_the_samples_loop() {
    let mut a = Asm::default();
    a.put(&[0xBE84_0380]); // s_mov_b32 s4, 0
    a.label("sample");
    lane_walk(&mut a, LANE, "head");
    a.put(&[
        0x8004_8104, // s_add_u32 s4, s4, 1
        0xBF0A_8404, // s_cmp_lt_u32 s4, 4
    ]);
    a.branch(0x5, "sample"); // s_cbranch_scc1 sample
    let p = a.program();
    let w = found(&p).expect("a lane walk in a loop");
    assert_eq!(w.counts(), (1, 0));
    let nest = &w.nests[0];
    // The walk is the inner loop; the samples' loop is not a walk.
    let st = structure::structure(&p).unwrap();
    let succ = walks::successors(&st.exits).unwrap();
    let loops = walks::loops(&succ).unwrap();
    assert_eq!(loops.headers.len(), 2);
    let samples = loops.headers.iter().position(|&h| h != nest.header).unwrap();
    let walk = loops.headers.iter().position(|&h| h == nest.header).unwrap();
    assert_eq!(loops.parent[walk], Some(samples));
    // Its reset is in the samples' loop: each sample starts a new walk.
    assert_eq!(nest.resets.len(), 1);
    assert!(loops.body[samples][nest.resets[0]]);
    assert!(!nest.blocks.contains(&nest.resets[0]));
    assert!(!nest.blocks.contains(&loops.headers[samples]));
}

#[test]
fn a_node_test_outside_a_loop_is_refused() {
    let mut a = Asm::default();
    descriptor(&mut a, true, WORD3);
    bvh64(&mut a, 13);
    assert_eq!(found(&a.program()), Err(walks::OUTSIDE));
}

#[test]
fn two_node_tests_in_one_loop_are_refused() {
    let mut a = Asm::default();
    descriptor(&mut a, true, WORD3);
    a.put(&[0xBE82_0380, 0x7E28_0280]); // s_mov_b32 s2, 0; v_mov_b32 v20, 0
    a.label("head");
    bvh64(&mut a, 13);
    bvh64(&mut a, 17);
    ds_write(&mut a, 20, 13, 0);
    ds_pop(&mut a, 1, 20, 15);
    lane_latch(&mut a, 1, 2, "head");
    assert_eq!(found(&a.program()), Err(walks::TWO));
}

#[test]
fn lane_walks_without_what_the_shape_needs_are_refused() {
    for (what, l) in [
        ("no pop", Lane { pop: false, ..LANE }),
        ("no push", Lane { push: false, ..LANE }),
        ("a 32-bit node test", Lane { wide: false, ..LANE }),
        ("boxes not sorted", Lane { sort: false, ..LANE }),
        ("no barycentrics", Lane { word3: WORD3 & !crate::bvh::RETURN_BARYCENTRICS, ..LANE }),
    ] {
        let mut a = Asm::default();
        lane_walk(&mut a, l, "head");
        assert_eq!(found(&a.program()), Err(walks::NEITHER), "{what}");
    }
}

#[test]
fn wave_walks_without_what_the_shape_needs_are_refused() {
    for (what, w) in [
        ("no pushes of pairs", Wave { push: false, ..WAVE }),
        ("no pop of a pair", Wave { pop: false, ..WAVE }),
        ("no pop of a lane's stack", Wave { lane_pop: false, ..WAVE }),
    ] {
        let mut a = Asm::default();
        wave_walk(&mut a, w);
        assert_eq!(found(&a.program()), Err(walks::NEITHER), "{what}");
    }
}

#[test]
fn a_loop_that_begins_the_program_has_no_entry_to_reset_at() {
    // 0 -> 1 -> 0 (block 0 heads the loop), 1 -> 2: no block leads in from outside, so a walk
    // there is refused (the IR never makes one: it refuses a branch to the program's entry).
    let succ = vec![vec![1], vec![0, 2], vec![]];
    let loops = walks::loops(&succ).unwrap();
    assert_eq!(loops.headers, vec![0]);
    assert_eq!(walks::entries(&succ, &loops, 0), Vec::<usize>::new());
    // The same loop one block in is entered from that block.
    let succ = vec![vec![1], vec![2], vec![1, 3], vec![]];
    let loops = walks::loops(&succ).unwrap();
    assert_eq!(walks::entries(&succ, &loops, 0), vec![0]);
    // (and a loop that is not there has none)
    assert_eq!(walks::entries(&succ, &loops, 5), Vec::<usize>::new());
    let mut a = Asm::default();
    a.label("head");
    descriptor(&mut a, true, WORD3);
    a.branch(0x5, "head"); // s_cbranch_scc1 head
    assert!(ir::build(&a.code(), false, 64).is_err(), "a branch to the entry");
}

#[test]
fn nodes_in_a_buffer_of_the_host_or_not_held_are_refused() {
    let mut a = Asm::default();
    lane_walk(&mut a, LANE, "head");
    let p = a.program();
    let st = structure::structure(&p).unwrap();
    let mut s = sites(&p);
    s[0].1 = BvhNodes::Resource;
    assert_eq!(walks::walks(&p, &st, &s), Err(walks::RESOURCE));
    let site = sites(&p)[0];
    let beyond = [((p.blocks.len(), 0), site.1)];
    assert_eq!(walks::walks(&p, &st, &beyond), Err(walks::NOT_HELD));
    let past = [((site.0.0, p.blocks[site.0.0].insts.len()), site.1)];
    assert_eq!(walks::walks(&p, &st, &past), Err(walks::NOT_HELD));
    // (and a program with no node test has no walk)
    assert_eq!(walks::walks(&p, &st, &[]), Ok(Walks::default()));
}

#[test]
fn an_indirect_exit_is_refused() {
    let exits = [LaneExit::Jump(1), LaneExit::Indirect];
    assert_eq!(walks::successors(&exits), Err(walks::INDIRECT));
    // (a branch to no block)
    assert_eq!(walks::successors(&[LaneExit::Jump(2), LaneExit::End]), Err(walks::NOT_HELD));
    // In a program: the handover to an address in registers.
    let mut a = Asm::default();
    lane_walk(&mut a, LANE, "head");
    a.put(&[0xBE80_2000]); // s_setpc_b64 s[0:1]
    let p = a.program();
    let st = structure::structure(&p).expect("structure");
    assert!(st.exits.contains(&LaneExit::Indirect), "{:?}", st.exits);
    assert_eq!(walks::walks(&p, &st, &sites(&p)), Err(walks::INDIRECT));
}

#[test]
fn an_edge_into_a_loop_past_its_header_is_refused() {
    // 0 -> 1, 0 -> 2, 1 <-> 2: a loop of 1 and 2 with two ways in.
    let succ = vec![vec![1, 2], vec![2], vec![1, 3], vec![]];
    assert_eq!(walks::loops(&succ), Err(walks::IRREDUCIBLE));
}

#[test]
fn dominators_follow_the_lanes_edges() {
    // 0 -> 1 | 2 -> 3 (a diamond), 3 -> 4 -> 3 (a loop), 4 -> 5; 6 unreached.
    let succ = vec![vec![1, 2], vec![3], vec![3], vec![4], vec![3, 5], vec![], vec![5]];
    let order = walks::reverse_postorder(&succ);
    assert_eq!(order[0], 0);
    assert_eq!(order.len(), 6);
    assert!(!order.contains(&6));
    let idom = walks::dominators(&succ, &order);
    assert_eq!(idom, vec![0, 0, 0, 0, 3, 4, usize::MAX]);
    let loops: Loops = walks::loops(&succ).unwrap();
    assert_eq!(loops.headers, vec![3]);
    assert_eq!(
        (0..7).filter(|&b| loops.body[0][b]).collect::<Vec<_>>(),
        vec![3, 4]
    );
    assert_eq!(loops.innermost, vec![None, None, None, Some(0), Some(0), None, None]);
    assert_eq!(loops.parent, vec![None]);
    assert!(!loops.reached[6]);
}

#[test]
fn loops_nest_by_their_bodies() {
    // 0 -> 1 -> 2 -> 2 (a loop of one block) -> 3 -> 1 (the loop around it) -> 4;
    // a self loop is its own header's back edge.
    let succ = vec![vec![1], vec![2], vec![2, 3], vec![1, 4], vec![]];
    let loops = walks::loops(&succ).unwrap();
    assert_eq!(loops.headers, vec![1, 2]);
    assert_eq!(loops.parent, vec![None, Some(0)]);
    assert_eq!(loops.innermost, vec![None, Some(0), Some(1), Some(0), None]);
    // (an empty graph has none)
    assert_eq!(walks::loops(&[]).unwrap().headers, Vec::<usize>::new());
}

#[test]
fn every_refusal_has_its_place_in_the_reasons_the_cache_keeps() {
    for why in walks::REFUSALS {
        assert!(super::RayTracing::WHY.contains(&why), "{why}");
        let r = super::RayTracing::Emulated(why);
        assert_eq!(super::RayTracing::from_words(r.words()), Some(r));
    }
}

/// The recogniser over the title's trace programs, saved from its archive on this PC
/// (`VICTORY_SHADER_ONLY=<hashes> VICTORY_SHADER_SAVE=<folder> victory shader-info <files>`)
/// into the folder `VICTORY_WALKS_DIR` names: prints how many programs are found of each
/// shape and why the others are refused, and nothing of the programs themselves.
#[test]
#[ignore = "needs containers saved from the title's archive (VICTORY_WALKS_DIR)"]
fn the_saved_trace_programs_walks_are_counted() {
    let Some(dir) = std::env::var_os("VICTORY_WALKS_DIR") else {
        eprintln!("VICTORY_WALKS_DIR is not set");
        return;
    };
    let mut entries: Vec<_> = std::fs::read_dir(&dir).expect("the folder").filter_map(Result::ok).collect();
    entries.sort_by_key(|e| e.file_name());
    let (mut lane, mut wave, mut mixed, mut without) = (0, 0, 0, 0);
    let (mut lane_walks, mut wave_walks) = (0, 0);
    let mut refused: std::collections::BTreeMap<String, usize> = Default::default();
    for e in entries {
        let Ok(bytes) = std::fs::read(e.path()) else { continue };
        // As the translation reads a container, up to the lowering.
        let found = (|| -> Result<Walks, String> {
            let c = crate::Container::parse(&bytes).map_err(|e| e.to_string())?;
            let part = c.native_part().ok_or("no native part")?;
            let mut native = crate::native_programs(part.data)
                .map_err(|e| e.to_string())?
                .into_iter()
                .find(|n| matches!(n.stage, HwStage::Vs | HwStage::Ps | HwStage::Cs | HwStage::Ms))
                .ok_or("no program")?;
            let p = crate::spill::build(&native).map_err(|e| e.to_string())?;
            let st = structure::structure(&p).map_err(|e| e.to_string())?;
            let mut res = resource::track(&p, &native.layout, native.stage, Some(&st));
            if res.is_err() && crate::pieces::place_heap(&mut native, &p) {
                res = resource::track(&p, &native.layout, native.stage, Some(&st));
            }
            let res = res.map_err(|e| e.to_string())?;
            walks::walks(&p, &st, &res.bvh).map_err(str::to_owned)
        })();
        match found {
            Ok(w) => {
                let (l, v) = w.counts();
                lane_walks += l;
                wave_walks += v;
                match (l, v) {
                    (0, 0) => without += 1,
                    (_, 0) => lane += 1,
                    (0, _) => wave += 1,
                    _ => mixed += 1,
                }
            }
            Err(why) => *refused.entry(why).or_default() += 1,
        }
    }
    eprintln!(
        "programs of lane walks {lane}, of wave walks {wave}, of both {mixed}, of none {without}; \
         walks: lane {lane_walks}, wave {wave_walks}; refused {:?}",
        refused
    );
}
