//! The title's walks lowered to ask the card's ray tracing cores where they begin
//! (`intersect.rs`, the hardware walks): the two shapes the recogniser finds
//! ([`super::walks`]), written as instruction dwords in small (`walks_tests.rs`), lowered with
//! the host's walks on, off and in check mode, and validated by `dxil.dll` when it is there.
//!
//! What is pinned here: a recognised walk traces inline (the module declares raytracing tier
//! 1.1) and binds the slot table and the slots' views; with the walks off, or a walk not
//! recognised, the program is the one the lowering made before the walks could ask, byte for
//! byte; and each lowering says where its walks run.

use super::walks_tests::{Asm, LANE, Lane, WAVE, lane_walk, wave_walk};
use super::{
    HostShader, RAY_QUERY_CHECK, RAY_QUERY_OFF, RAY_QUERY_ON, RayTracing, SLOT_RT_COUNTS, SLOT_RT_TABLE, USER_RT_COUNTS, lower,
    validator, walks,
};
use crate::native::RootType;
use crate::dxbc::{Container, FourCC};
use crate::native::{ComputeIo, HwStage, NativeProgram, StageIo};
use crate::{io, ir, resource, structure};

/// Threads of the test programs' group: one wave of 32.
const THREADS: u32 = 32;
/// `SFI0`'s raytracing tier 1.1 bit: the module traces inline.
const TIER_1_1: u64 = 0x10_0000;

/// A compute program of `code` with no resources and 512 bytes of LDS (the walks' stacks).
fn native(code: Vec<u8>) -> NativeProgram {
    NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 40,
        layout: Vec::new(),
        used: Vec::new(),
        io: StageIo::Cs(ComputeIo {
            rsrc2: 1 << 15,
            threads: [THREADS, 1, 1],
        }),
        code,
    }
}

/// `native` lowered with the host's walks in `mode`; `plain`: without the walks asking
/// (the lowering as it was before them), whatever the mode.
fn lowered(native: &NativeProgram, mode: u32, plain: bool) -> lower::Lowered {
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("resource::track");
    let io = io::raise(&p, native).expect("io::raise");
    let parts = lower::Parts {
        native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
    };
    lower::TEST_RAY_QUERY.set(Some(mode));
    let l = if plain { lower::lower_walks(&parts, false, None) } else { lower::lower(&parts) };
    lower::TEST_RAY_QUERY.set(None);
    l.expect("the walk program lowers")
}

/// The validator, where `dxil.dll` is.
fn validator() -> Option<validator::Validator> {
    validator::Validator::load(validator::Validator::default_path().as_deref()).ok()
}

/// Validates `dxil` when the validator is there.
fn validate(dxil: &[u8], what: &str) {
    match validator() {
        Some(mut v) => v.validate(&mut dxil.to_vec()).unwrap_or_else(|e| panic!("{what}: {e:?}")),
        None => eprintln!("no dxil.dll; {what} is not validated"),
    }
}

/// The shader feature bits of a container (`SFI0`).
fn features(dxil: &[u8]) -> u64 {
    let c = Container::parse(dxil).expect("a container");
    let part = c.part(FourCC::SFI0).expect("SFI0");
    u64::from_le_bytes(part.data[..8].try_into().expect("8 bytes"))
}

/// The host's view of a lowering: whether it binds the slots' views (`USER_RT_VIEWS`).
fn binds_views(l: &lower::Lowered) -> bool {
    HostShader {
        stage: HwStage::Cs,
        dxil: Vec::new(),
        user_data: l.user_data.clone(),
        samplers: Vec::new(),
        static_samplers: Vec::new(),
        root_cbvs: Vec::new(),
        root_srvs: Vec::new(),
        root_uavs: Vec::new(),
        root_indexed_views: Vec::new(),
        ray_tracing: l.ray_tracing,
    }
    .rt_views()
}

/// Asks the hardware: traces inline, reads the slot table and the slots' views.
fn asks(l: &lower::Lowered, what: &str) {
    assert_ne!(features(&l.dxil) & TIER_1_1, 0, "{what}: SFI0 says raytracing tier 1.1");
    assert!(l.root_srvs.contains(&SLOT_RT_TABLE), "{what}: the slot table t251, {:?}", l.root_srvs);
    assert!(binds_views(l), "{what}: the host word of the slots' views");
}

/// Asks nothing of the hardware.
fn asks_nothing(l: &lower::Lowered, what: &str) {
    assert_eq!(features(&l.dxil) & TIER_1_1, 0, "{what}: no inline ray tracing");
    assert!(!l.root_srvs.contains(&SLOT_RT_TABLE), "{what}: no slot table");
    assert!(!binds_views(l), "{what}: no slots' views");
}

fn lane_program(l: Lane) -> NativeProgram {
    let mut a = Asm::default();
    lane_walk(&mut a, l, "head");
    native(a.code())
}

fn wave_program() -> NativeProgram {
    let mut a = Asm::default();
    wave_walk(&mut a, WAVE);
    native(a.code())
}

#[test]
fn a_lane_walk_asks_the_hardware_and_validates() {
    let program = lane_program(LANE);
    let l = lowered(&program, RAY_QUERY_ON, false);
    assert_eq!(l.ray_tracing, RayTracing::Hardware { walks: 1 });
    asks(&l, "a lane walk");
    validate(&l.dxil, "a lane walk asking the hardware");
    assert_eq!(l.ray_tracing.to_string(), "hardware, 1 walk");
}

#[test]
fn a_wave_walk_asks_the_hardware_and_validates() {
    let program = wave_program();
    let l = lowered(&program, RAY_QUERY_ON, false);
    assert_eq!(l.ray_tracing, RayTracing::Hardware { walks: 1 });
    asks(&l, "a wave walk");
    validate(&l.dxil, "a wave walk asking the hardware");
}

#[test]
fn check_mode_traces_too() {
    for (what, program) in [("lane", lane_program(LANE)), ("wave", wave_program())] {
        let l = lowered(&program, RAY_QUERY_CHECK, false);
        assert_eq!(l.ray_tracing, RayTracing::Hardware { walks: 1 }, "{what}");
        asks(&l, what);
        validate(&l.dxil, what);
        // (it never begins past the origin: not the program the bound makes)
        assert_ne!(l.dxil, lowered(&program, RAY_QUERY_ON, false).dxil, "{what}");
    }
}

/// Whether a lowering reads the host word of where its check counts begin (`USER_RT_COUNTS`).
fn counts_at(l: &lower::Lowered) -> bool {
    l.user_data.iter().any(|u| u.root == RootType::Other(USER_RT_COUNTS))
}

/// Check mode counts into u251, once a wave: the counts buffer and the word of where the
/// program's counts begin are bound, the adds are wave operations and atomics, and it
/// validates; with the walks on and not checking none of that is there.
#[test]
fn check_mode_counts_and_on_counts_nothing() {
    // Atomic adds a site makes: a world test (the walk without a slot, 1 count), its trace
    // (4), and the title's triangle hits (3), each count a low dword's add and its carry.
    let (world, trace, hits) = (2, 8, 6);
    for (what, program, adds) in [
        // one site: the world test, its trace and its triangles
        ("lane", lane_program(LANE), world + trace + hits),
        // the top-level site as the lane's; the bottom-level one has only triangles
        ("wave", wave_program(), world + trace + hits + hits),
    ] {
        let check = lowered(&program, RAY_QUERY_CHECK, false);
        assert_eq!(check.ray_tracing, RayTracing::Hardware { walks: 1 }, "{what}");
        assert!(check.root_uavs.contains(&SLOT_RT_COUNTS), "{what}: the counts u251, {:?}", check.root_uavs);
        assert!(counts_at(&check), "{what}: the host word of where the counts begin");
        assert!(check.wave_ops, "{what}: the counts are added up over the wave");
        assert_eq!(check.atomics, adds, "{what}: one add a count and its carry, at every place counted");
        validate(&check.dxil, what);
        let on = lowered(&program, RAY_QUERY_ON, false);
        assert!(!on.root_uavs.contains(&SLOT_RT_COUNTS), "{what}: no counts when on");
        assert!(!counts_at(&on), "{what}: no word of the counts when on");
        assert_eq!(on.atomics, 0, "{what}: no atomics when on");
    }
}

#[test]
fn with_the_walks_off_the_program_is_the_one_before_them() {
    for (what, program) in [("lane", lane_program(LANE)), ("wave", wave_program())] {
        let off = lowered(&program, RAY_QUERY_OFF, false);
        assert_eq!(off.ray_tracing, RayTracing::Emulated(RayTracing::OFF), "{what}");
        asks_nothing(&off, what);
        validate(&off.dxil, what);
        // The same bytes as a lowering that never runs the walks pass, with the host's walks
        // on or off: nothing of them is left in the program when they do not ask.
        for mode in [RAY_QUERY_OFF, RAY_QUERY_ON] {
            assert_eq!(off.dxil, lowered(&program, mode, true).dxil, "{what}, mode {mode}");
        }
        assert_ne!(off.dxil, lowered(&program, RAY_QUERY_ON, false).dxil, "{what}: the walks ask when on");
    }
}

#[test]
fn a_walk_not_recognised_stays_emulated_byte_for_byte() {
    let program = lane_program(Lane { pop: false, ..LANE });
    let on = lowered(&program, RAY_QUERY_ON, false);
    assert_eq!(on.ray_tracing, RayTracing::Emulated(walks::NEITHER));
    asks_nothing(&on, "a walk of neither shape");
    assert_eq!(on.dxil, lowered(&program, RAY_QUERY_OFF, false).dxil);
    assert_eq!(on.ray_tracing.to_string(), format!("emulated: {}", walks::NEITHER));
}

#[test]
fn a_program_without_node_tests_has_no_walks() {
    // s_mov_b32 s0, 0
    let mut a = Asm::default();
    a.put(&[0xBE80_0380]);
    let program = native(a.code());
    for mode in [RAY_QUERY_OFF, RAY_QUERY_ON, RAY_QUERY_CHECK] {
        let l = lowered(&program, mode, false);
        assert_eq!(l.ray_tracing, RayTracing::NoWalks, "mode {mode}");
        asks_nothing(&l, "no node test");
    }
    assert_eq!(RayTracing::NoWalks.to_string(), "none");
    assert_eq!(RayTracing::Hardware { walks: 3 }.to_string(), "hardware, 3 walks");
}

#[test]
fn the_reason_a_walk_does_not_lower_comes_back_from_the_cache() {
    let r = RayTracing::Emulated(RayTracing::NOT_LOWERED);
    assert_eq!(RayTracing::from_words(r.words()), Some(r));
    assert_eq!(*RayTracing::WHY.last().unwrap(), RayTracing::NOT_LOWERED, "a new reason goes at the end");
}
