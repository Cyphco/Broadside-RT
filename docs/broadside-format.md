# The title's ray-tracing structures and how they are built

Format memo for the native ray-tracing work (`VICTORY_RT_NATIVE=1`). It
collects in one place what the tree already knows, with where each fact
lives, and what the runs of 2026-11-26 added. Nothing here is taken from the
game's files: layouts are of interfaces and of what our own code reads.

## Who does what

- The title keeps its acceleration structures in plain title memory and
  walks them in its own compute programs. The only GPU help is one
  instruction that tests a ray against one node; the stack, instance
  transforms and hit logic are the program's code
  (`crates/victory-shader/src/bvh.rs:8-11`).
- The node test is lowered to DXIL arithmetic (`crates/victory-shader/src/emit/intersect.rs`)
  and has a CPU reference that matches it dword for dword
  (`crates/victory-shader/src/bvh.rs:1-6`).
- Structures are built by the console's builder library, which the title
  calls through seven functions of a DXR-shaped class. Its programs are
  compute shaders with a spilled user-data table
  (`crates/victory-shader/src/spill.rs`, `crates/victory-gpu/src/pipeline.rs`
  `of_builder`), 53 host pipelines in the runs here.
- With `VICTORY_RT_NATIVE=1` those seven calls pass through
  `crates/victory-hle/src/modules/bvh_builder.rs` (bound by
  `apps/victory/src/run.rs`, after the FidelityFX interposer). They are
  counted and timed, hand the GPU side each structure's and scratch
  memory's length, the size slot of each build and a copy's length by its
  mode, and are forwarded (`docs/fork-ray-tracing.md`, "The native path");
  this is the seam a builder of our own would replace call by call.

## Nodes

All from `crates/victory-shader/src/bvh.rs` (module documentation, lines
13-56):

| item | layout |
|---|---|
| node pointer | low 3 bits the kind, the rest the byte offset in 8-byte units; node at `(pointer >> 3) << 6` past the descriptor's base |
| kinds | 0-3 triangle 0-3 of a triangle node, 4 box node of 16-bit floats (64 B), 5 box node of 32-bit floats (128 B), 6 instance, 7 procedural |
| box node | four child pointers at bytes 0-15 (`0xffff_ffff` none), then four boxes min xyz, max xyz from byte 16 |
| triangle node | five vertices of three floats at bytes 0-59, a dword at 60 with one byte a triangle naming which vertices the barycentrics weigh; triangle `k` uses `TRIANGLE_VERTICES[k]` (line 76) |
| descriptor | 40-bit base in 256-byte units; bit 63 box sorting; bit 120 barycentric return; type 8 in dword 3 bits 31:28 (lines 78-85) |

## Structure header and instances

From `docs/fork-ray-tracing.md` (lines 69-81): dword 0 holds flags (0x8000
bottom level, 0x4 compacted, 0x2 rehydrated, 0x100 still packed), dword 1 the
size in 64-byte nodes, dword 3 the number of elements, 4-9 the bounds, 10 the
offset of the box nodes, 12 the root's node pointer, 13 the offset of the
elements, 14 the offset of the parent table. A top-level instance is 128
bytes at offset 13.

The static world's structures ship packed and are unpacked in place on the
GPU, once. Dynamic ones are built every frame or refitted, their compacted
size is stored into a small title buffer, and the title copies each to a
place of that size.

## The builder's interface

Signatures as the imports name them; structs in
`crates/victory-hle/src/modules/bvh_builder.rs`.

| call | arguments |
|---|---|
| constructor | device, one flag (0 in the runs here) |
| build, batched | command list, count, array of `BatchedDesc` |
| rehydrate, batched | command list, count, array of `BuildDesc`, array of one 64-bit value a structure |
| copy | command list, destination, source, mode |
| prebuild info | `Inputs`, a stream description (null in the calls seen), `PrebuildInfo` out |
| Morton width | 64-bit or 32-bit codes; set around every batch |

`Inputs` (24 B), `BuildDesc` (48 B) and `PrebuildInfo` (24 B) are Direct3D
12's own, with title addresses where a PC has GPU addresses.

`BatchedDesc` is not public. Read off traced calls (`VICTORY_RT_TRACE=1`,
run rt-1, every batch seen):

| offset | field |
|---|---|
| 0x00 | `BuildDesc`: destination, inputs, source (0 for a fresh build), scratch |
| 0x30 | u32 count of post-build facts asked (1), u32 zero |
| 0x38 | pointer to that many 16-byte `PostbuildDesc` (title address to store at, u32 kind) |
| 0x40 | two zero qwords |

What the calls looked like:

- Builds are of bottom levels with flags 0x0a, 0x0b or 0x06 (compaction
  allowed, plus fast build, update, or fast trace), 1 to 33 geometries, in
  batches of 16.
- Unpackings name the same address as destination and source (in place),
  flags 0x14, scratch 0. The second array's value is the destination's low
  32 bits under a different high part; what it names is not known yet.
- Prebuild sizes are computed on the CPU by the library (no command list).
- Copies: compactions (mode 1) only. Run B's standing lines counted 0.34
  compactions a frame and F's 0.32, with no clone and no other mode; the 12
  traced copies of B were all mode 1.
- The first top-level builds, as run B traced them
  (victory-nvidia-play-20261128-020646-26992, 02:08:03 UTC, the four
  "one of the first top-level builds or updates" lines of kind top): fresh
  builds (source 0) of 2994, 1340, 1 and 1 instances, flags 0x4 (fast trace)
  for the first and 0 for the others, layout 0 (an array). The instances are
  Direct3D's 64-byte records: a 3x4 matrix in dwords 0-11, id (24 bits) and
  mask in dword 12, hit group offset and flags (0x09, 0x08 seen) in dword 13,
  the bottom level's title address in dwords 14-15.
- The first updates in the same run were of bottom levels, in place
  (destination and source the same address), flags 0x2b (update allowed,
  compaction allowed, fast build, perform update), 2 to 39 geometries.

The post-build pointer is the address the title later reads a compacted
size from. Knowing it per build, at the call, is what a fix of the size
race (`crates/victory-gpu/src/memory.rs`, `sizes_wait`) can stand on: the
call can be tied to its slot without guessing from a dispatch's root views.

## What the runs showed

- rt-1: the first builder dispatch made every builder pipeline one after
  another on the recording thread; the frame stood 32 s and the title's
  watchdog ended the run. Fixed: they go to the workers at creation
  (`pipeline/make.rs` `ahead`).
- rt-2: the builder ran (53 pipelines; some 215 structures built and 92
  unpacked a second while the world streamed in; 1.2 GiB held in 19 arenas).
  Frames then took 8 to 20 s and the watchdog ended the run again. The
  recording threads spent 36 s a frame against 95 ms without the builder;
  the fault budget (2,048 pages for a run) was used up while some 2,500
  pages a frame were still found without a copy. The cause, found in rt-4
  with the by-address line's time split by section: the twentieth arena
  could not be had (no hole of 64 MiB left in [4 GiB, 2^37), where the
  title's own memory lies) and every builder dispatch asked for it again,
  5 to 18 s of every frame under the module's mutex. Fixed: arenas fall
  back to anywhere below 2^40 and a failure backs off (`memory.rs`
  `another`, `upload.rs` `reserve_out_of_reach`).
- rt-3: the same settings, and the address space happened to have room: 25
  arenas, no failure, 75 ms a frame in the world at the end.
- rt-4: the builder's calls size the structures (`structure_extent`); the
  run ended as rt-2 did, at 19 arenas.
- rt-5: with the arena fix, 23 arenas and no failure. Root views sized by
  the builder's calls 150 to 430 a frame, by a guess 6 to 100; pages found
  without a copy 250 to 430 a frame (830 in rt-3), cause not found yet.
  About 300 ms a frame while the world's host pipelines were being made,
  66 to 79 ms after.

## Measuring the builder (step 0)

Two switches, both off, both on top of `VICTORY_RT_NATIVE=1` (which is what
puts the layer in front of the builder's calls). Through the launcher:
`-More @{ VICTORY_RT_NATIVE = '1'; VICTORY_BVH_STATS = '1' }`, and
`VICTORY_BVH_SIZE_EARLY = '1'` the same way. Run on 2026-11-27: runs B, C
and F of `docs/fork-ray-tracing.md` ("The native path"), with their logs.

`VICTORY_BVH_STATS=1` reads the geometry descriptions of each bottom level
(the library has just read them itself), records two card timestamps around
each call of the builder in the title's list, and writes one line every ten
seconds, per frame over the frames since the last line:

- `card ms`: the card's time for each kind of call, with the calls a frame in
  brackets. Kinds: `bottom`, `top`, `update` (every build of the batch is an
  update), `mixed`, `compact` (copy mode 1), `copy` (any other mode),
  `rehydrate`. The numbers are of calls recorded at least eight frames before,
  and each is an upper bound: card work still running when the first stamp is
  written counts in that call. `stamps not read` are pairs the card had not
  written.
- `builds`: bottom levels, top levels and updates; `geometries`, `triangles`,
  `boxes` (procedural) and `instances`, as the descriptions say.
- `prebuild ... B a triangle`: the library's result size over the triangles,
  for bottom levels whose every geometry read as triangles.
- `copies`: by mode (0 clone, 1 compact, 2 decode, 3 serialise, 4 deserialise,
  other).
- `descriptions`: geometries by kind, `v<vertex format>/i<index format>`,
  `boxes`, or `unread` (did not read as Direct3D's). The first of each kind is
  also logged whole, once, with `plausible`.

The geometry description is read as Direct3D's 56 bytes. It was a guess until
a run showed `unread` at zero; in runs B, C and F no description failed to
read (`unread` does not appear in their lines), with 16-bit typeless indices
(53) taken since 3ded815. Descriptions a frame, by kind: B `v6/i53` 341.7,
`v6/i57` 42.1, `v16/i53` 0.3; C 278.5, 45.8, 0.3; F 312, 47, 0.2. No
procedural boxes in any. The layout:

| offset | field |
|---|---|
| 0x00 | type (0 triangles, 1 procedural boxes) |
| 0x04 | flags (1 opaque, 2 any-hit once) |
| 0x08 | transform address (boxes: the count) |
| 0x10 | index format, vertex format (boxes: the address) |
| 0x18 | index count, vertex count (boxes: the stride) |
| 0x20 | indices address |
| 0x28 | vertices address |
| 0x30 | vertex stride |

The formats are DXGI's numbers: 0 none, 6 `R32G32B32_FLOAT`, 10
`R16G16B16A16_FLOAT`, 13 `R16G16B16A16_SNORM`, 16 `R32G32_FLOAT`, 42
`R32_UINT`, 53 `R16_TYPELESS`, 57 `R16_UINT` (`plausible` also accepts a few
others for vertices). The title's are vertex formats 6 and 16 and index
formats 53 and 57.

`VICTORY_BVH_SIZE_EARLY=1` stores the prebuild size into the size slot on the
CPU, at the build call. The prebuild size is never smaller than the compacted
size (Direct3D 12's contract), so a title that reads the slot before our
submission has landed in it allocates room to spare instead of reaching over
its neighbour. What shaders write over such a slot is not brought back to
title memory, or a late copy-back would put an older structure's size over a
newer one's. The cut is in `Shadow::gpu_writes`, because size slots are
declared as shader-written in two places: `small` in `memory.rs`, and the root
and table views of `draw.rs`; every declaration goes through it. Only the
8-byte slots written early are cut out of a declared shader write
(`size_slots_cut` in `memory.rs`): the rest of the buffer comes back as
before, and a slot whose buffer the title has freed is let go. The line says
how many sizes were written or refused, how many copies found them in the
slot, how many declared writes were cut around a slot, and how many lists had
a builder dispatch other than the size program's write such a buffer.

Limits: with `VICTORY_INPLACE` the card writes title memory itself and the
early value is not protected; writes through views a shader picks from the
heap are not cut (the builder names its memory by root views and addresses);
and the cost is memory, since compacted copies become as large as the builds.

Run C (victory-nvidia-play-20261128-021116-39408) against B: 1,065 of 1,763
copies (60.4 %) found the early size in the slot, the library's call changed
it 0 times, and the accesses lost below 4 GiB rose from 12.0 a frame to
35.25. It stays off.

## Not known yet

- The stream description of the prebuild call (null in every traced call).
- What takes a size written early out of its slot before the copy is
  recorded (run C).
- The packed form of the static structures: until it is decoded their
  unpacking stays with the library's own programs.
- How the console rounds in the node test and orders equal entries
  (`crates/victory-shader/src/bvh.rs:65-69`).
