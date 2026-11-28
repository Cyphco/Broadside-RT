# Ray tracing in this fork: what the title does and what has been built

Status, 2026-11-25, midday: **with `VICTORY_BVH_BUILDER=1` rooms get their
indirect light** (runs light-10, light-11, n19), for some 40 ms more of the
card's time a frame (the dorm: 75 of 90 ms busy against 34 of 64). Off by
default. **`VICTORY_AMBIENT=1`** puts an estimate of that light in its place
for next to nothing (below).

Status, 2026-11-27, evening (Pacific; the logs are named by UTC, 11-28):
**`VICTORY_RT_NATIVE=1`** puts the layer in front of the title's builder
calls and lets the same translated builder run. It reaches the world and
keeps running (no crash, no removed device in any run), at 59.4 ms a frame
against 39.0 without it (2560x1440, below). It is still marked untested:
no run lasted fifteen minutes, no 21:9 or 32:9 run reached the world, title
memory reached its page cap in the longest run, and no picture was compared.

Status, 2026-11-28: **`VICTORY_RT_HW=1`** (with `VICTORY_RT_NATIVE=1`) has
the card's ray tracing cores bound the title's walks (below, "The card's ray
tracing cores"). Built and unit-tested, not yet run in the game. Off by
default.

## What the title does

The title's indirect light (probes, bounce, reflections) and the
shadows of its lamps and sun are ray traced. Without them, anything the sun
does not hit directly is black: interiors, the shadowed side of a face, rooms
lit only by lamps.

The title does not use a ray-tracing API:

- Traversal is ordinary compute-shader code: a stack in shared memory per
  lane, or, for the top level of the wave walks (below), one stack the whole
  wave shares; and loads through raw 40-bit addresses of title memory.
- The static world's acceleration structures ship pre-built in the title's
  data, in the console GPU's native node format (64-byte nodes: box nodes with
  four children and 16-bit float bounds, 128-byte box nodes with 32-bit float
  bounds, triangle nodes, instance nodes). They are unpacked on the GPU.
- A set of builder programs (from the title's `XboxBvhBuilder.dll`, 52 compute
  programs) builds and refits the dynamic structures on the GPU every frame.
- Only the per-node test is hardware: the instructions
  `image_bvh64_intersect_ray` and `image_bvh_intersect_ray`. One call tests a
  ray against a box node's four children (returning the hit children, nearest
  first) or against a triangle node (returning the intersection's numerator,
  denominator and barycentric numerators).

So the host's own ray tracing (DXR) cannot simply take the walks over: the
traversal loops live in 64 of the title's own programs, a DXR structure holds
no bytes they can read, and what the title shades after a hit is read from its
own nodes (below, "The title's two walks" and "The hardware path"). The
geometry is only partly hidden. At the builder's calls the title does
describe its dynamic geometry and instances in Direct3D's own records:
56-byte geometry descriptions with index format 53 (16-bit, typeless) or 57
and vertex format 6 or 16, read as such in runs B, C and F (`unread` 0 in
the world, 1 to 2 a frame while streaming), and 64-byte instance records for
the top levels. What its builds
never describe are the static world's structures, which ship packed in the
console's node format; their unpackings name geometry descriptions too, but
whether those read as Direct3D's is not known yet (the `statics` clause of
`VICTORY_BVH_STATS`). This fork runs the title's builder and traversal as
translated shaders and emulates the one instruction. With `VICTORY_RT_HW` the
card's ray tracing cores go in front of that: DXR structures are built from
the title's own builder calls, and each walk asks them first where along its
ray its nearest hit can be. The title's own walk, shortened to start there,
still finds the hit (below, "The card's ray tracing cores").

## The title's two walks (read from the trace programs' listings)

All 64 trace programs walk in one of two shapes, the ones the console
driver's inline RayQuery compiles to (the hit kind is literally
`den > 0 ? 0xFE : 0xFF`, flipped by the instance's facing flag). Counted by
the recogniser (`crates/victory-shader/src/emit/walks.rs`) over the 64
programs saved offline: **24 programs of lane walks (78 walks) and 40 of
wave walks (319 walks), none refused** (a first count off the listings said
25 and 39; it was a miscount).

- **Lane walks.** One loop a lane, the top level and the bottom levels
  through the same 64-bit node test (base 0, box sorting, barycentrics), a
  stack in LDS pushed with `ds_write_b32` and popped with one
  `ds_wrxchg_rtn_b32`. When the stack runs over, the walk goes on without
  it through the parent table (header dword 14). Among them the irradiance
  cache, primary probes, the gathers, the screen probes' mixed programs, the
  full shadow rays and collision.
- **Wave walks.** The top level walked by the whole wave with a 32-bit node
  test: the node pointer is the same for every lane, (pointer, lane mask)
  pairs go on a stack the wave shares (`ds_write2_b32`, popped with
  `ds_read2_b32`, at most 256), and at an instance each lane walks the bottom
  level in a loop of its own (a 32-bit test, a stack per lane from LDS byte
  1024). Among them the shadow traces, the shared visibility buffer and
  screen probes' binning, and the distant shadows.
- **Where the top level comes from** differs: a view in a descriptor table
  in some lane walks, a dword loaded from a title buffer in the wave walks
  and others. So the hardware path picks its structure by the node's title
  address, not by a binding (below).
- **Any-hit (alpha) code** runs on the candidate inside the innermost loop
  in the shadow traces, the visibility buffer and collision (by a rough
  reading); the others are opaque only.
- **After a hit** the shading reads the title's own nodes: the instance
  node's dwords 12, 13 and 15, and the triangle node's dword 12 (geometry
  index and flags), dwords 13-14 (primitive index), dword 15 (which vertex
  each barycentric weighs) and its vertex positions. DXR's inline query
  cannot give vertex positions, so the title's builder keeps running and
  its leaves stay where its walks find them.

## What this fork adds

1. **The builder programs translate** (all 52, with host pipelines on the RX
   7900 XTX; the title creates 53 such pipelines). They pass buffer addresses in a spilled parameter table
   rather than in descriptors. Added: the spilled user-data table, root
   unordered-access views (translator and host binding), byte and 16-bit buffer
   accesses, and several control-flow shapes.
2. **Title memory by raw address from shaders.** A directory with one entry per
   64 KiB of title address space leads a shader to the layer's host copy of
   that memory; loads, stores, atomic add/sub and float min/max go through it.
   Before a dispatch the host makes ready the memory its root views and root
   constants name.
3. **The ray test, emulated in DXIL.** Four slab tests and a sorting network
   for box nodes; a watertight ray/triangle test for triangle nodes; both forms
   of the instruction. A plain Rust reference lives in
   `crates/victory-shader/src/bvh.rs`; tests run the emitted DXIL on the GPU
   over 311 ray/node cases and compare with the reference bit for bit.
4. **The trace and shading programs translate** (59 of 64 trace programs, and
   the irradiance-cache shading program). This needed lane masks treated as
   plain numbers on some paths, and exact forms for programs written for
   64-lane waves running on a GPU with 32-lane waves.
5. **A safety rule on the host side.** The builder's stages run only while
   every builder pipeline the title has created has a host pipeline; otherwise
   none run (`VICTORY_BVH_BUILDER=1` asks for it; `VICTORY_BVH_QUARANTINE=1`
   also keeps the builder's stores out of title memory, for a first test). A
   partly working builder wrote garbage bounds into title memory and crashed
   the title.

## The native path (`VICTORY_RT_NATIVE=1`)

The switch binds the title's imports of the builder library's seven
functions to ours (`crates/victory-hle/src/modules/bvh_builder.rs`), which
call the library and hand the GPU side what its dispatches do not say, and
it lets the builder's stages run as `VICTORY_BVH_BUILDER=1` does. The
dispatches name a structure, its scratch memory and a copy's destination by
their start alone; the calls name lengths.

| call | what ours does before the library's own runs |
|---|---|
| constructor, destructor | counted; "the title made its structure builder" is logged |
| build, batched | for each build, asks the library's prebuild calculation again (it runs on the CPU and records nothing) and notes the structure's length and its scratch memory's (the larger of build and update scratch) for the GPU side (`victory_gpu::structure_extent`); keeps the slot the build stores its compacted size at, from the post-build facts of the batched description, and lets go of an older slot at the same address when a build names none (an update in place, its source its own address, keeps its structure's slot); counts bottom levels, top levels, updates and a top level's instances |
| copy | a compaction (mode 1) is as long as the size in its source's slot (`victory_gpu::structure_copied`); a clone (mode 0) as long as its source; the other modes are sized by the guess. Only compactions were seen |
| prebuild info | forwarded and timed |
| rehydrate, batched | forwarded and counted; a refusal is logged |
| Morton width | forwarded |

The structures are still built by the title's own 53 builder pipelines,
translated, in place in the layer's copies of title memory on the card;
nothing of them is staged in between, and the traversal is the title's own
programs as before. At start the log says "all seven of the title's builder
calls go through ours" (a warning names any that is missing) and "all of its
programs have host pipelines pipelines=53". Every ten seconds a standing line
"ray tracing (VICTORY_RT_NATIVE), over N frames ..." says what was built
(structures a second and a frame, bottom, top, updates, instances a top
level, unpacked, copies by mode) and traced (dispatches and draws a frame
that walk the structures), and the calls' time in the library and in ours.
`VICTORY_BVH_STATS=1` adds the card's time per kind of call and for the
dispatches that walk the structures (`trace`), and the geometry counts;
`VICTORY_RT_TRACE=1` logs the first calls of each kind whole.

### The runs it was measured in

All at 2560x1440, DLSS Quality, the launcher's fast set, in a window, from the
same save, on the RTX 5090. Medians of the ten-second lines in the world.

| run | log | build | switches |
|---|---|---|---|
| A | victory-nvidia-play-20261128-020342-26820 | 3ded815 | fast set only |
| B | victory-nvidia-play-20261128-020646-26992 | 3ded815 | + `VICTORY_RT_NATIVE=1 VICTORY_BVH_STATS=1 VICTORY_RT_TRACE=1` |
| C | victory-nvidia-play-20261128-021116-39408 | 3ded815 | + `VICTORY_RT_NATIVE=1 VICTORY_BVH_STATS=1 VICTORY_BVH_SIZE_EARLY=1` |
| F | victory-nvidia-play-20261128-023300-21164 | fc48f9c | + `VICTORY_RT_NATIVE=1 VICTORY_BVH_STATS=1` |

A, B and C had 65 to 75 s of world each, F about 197 s; the other runs of
that evening were closed at the PC before they counted. A drew 345 draws a
frame fewer than the others (programs that did not translate), so A against
the rest is not like for like.

What F built a frame: 65.6 bottom levels, 5 top levels with 957.5 instances
each, 64 updates; 359 geometries, 259,951 triangles, no procedural boxes;
compactions 0.32 a frame, no clones, no other copies; 16 dispatches and no
draws walked the structures. The library's prebuild size was 204 bytes a
triangle (B and C as well). 224 calls a second took 3.45 ms a second in the
library and 2.66 ms a second in ours.

### The frame cost

| | off (A) | on (F) | on (B) | on, early size (C) |
|---|---|---|---|---|
| ms a frame | 39.0 | 59.4 | 70.9 | 67.9 |
| card busy a frame, ms | 32.0 | 47.7 | 49.75 | 62.4 |
| submitting thread worked, ms | 31.5 | 56.8 | 58.75 | 66.7 |
| card ms, all builder kinds | - | 2.51 | 2.60 | 1.10 |
| card ms, trace (16 dispatches) | - | 18.36 | 11.30 | 20.63 |

Card ms a frame by kind, calls a frame in brackets:

| kind | F | B | C |
|---|---|---|---|
| bottom | 0 (0) | 0.00 (0) | 0.00 (0) |
| top | 0.41 (1) | 0.40 (1) | 0.43 (1) |
| update | 1.20 (3.7) | 0.89 (3.7) | 0.20 (2.9) |
| mixed | 0.86 (1.3) | 1.29 (1.3) | 0.44 (1.1) |
| compact | 0 (0.3) | 0.00 (0.4) | 0.00 (0.1) |
| copy | 0 | 0.00 (0) | 0.00 (0) |
| rehydrate | 0.04 (0) | 0.02 (0) | 0.03 (0) |

A call is one batch. Each figure is an upper bound: card work still running
when the first stamp is written counts in that call. The trace figure also
takes in any program outside the builder that stores by address, and it
swings a lot from line to line (B 3.20 to 36.61 ms, C 0.24 to 91.73).

So the switch costs the card time, not only the CPU's: 15.7 ms more a frame
busy in F, 17.75 in B, 30.4 in C (an older pair on the tree before the
merges, foxhound-20261127-014105 against -014712: 50-64 against 21-27). Of
it, the stamps account for 14 ms (B) to 22 ms (C), nearly all of it trace;
the rest is the rest of the frame the title draws with the switch on. In F
the submitting thread is the limit (it works 56.8 of 59.4 ms; the card is 80 %
busy and idle 10.8 ms a frame behind it); in C the card is (the submitting
thread waits for it 28.3 ms a frame). So in F card time taken out alone
would not shorten the frame; the submitting thread's would, down to the
card's 47.7 ms.

What still costs in F, besides trace: on the submitting thread lists' steps
20.7 ms (refreshes 11.8), copies in the card's memory 7.8, write watch 7.7,
waiting for flights 6.5, planning steps done on the card 5.9. The builder's
own steps there are small: settling 0.54 ms, landing 0.50, steps of ours 1.60.

### The size written early (`VICTORY_BVH_SIZE_EARLY=1`, off)

A compacted copy is as long as the size its build stored into a small title
buffer, which the title reads back and allocates by. On the card that size
lands as late as our submission (see "Known gaps"), so the title can read an
older structure's. Waiting for such submissions (`VICTORY_BVH_SIZES_WAIT=1`)
did not mend it. The early size was to replace that: at the build call, on
the title's thread, the library's prebuild size (never smaller than the
compacted one) is stored into the slot, and the card's later write over it is
cut out of what comes back. Tried in C against B:

| | B (off) | C (on) |
|---|---|---|
| copies that found the early size | - | 1,065 of 1,763 (60.4 %) |
| lost accesses below 4 GiB a frame | 12.0 | 35.25 |
| card ms, trace | 11.30 | 20.63 |
| card busy a frame, ms | 49.75 | 62.4 |
| pages taken a minute | 5,319 | 2,779 |

The library's call changed an early size 0 times, so what takes it out of
the slot before the copy is not known. It needed 95 % of copies and a tenth of
B's losses; it stays off and the race stays open.

### The upload scan

A top level's instances are in a list's upload memory: a structure's address
is an instance's last 8 bytes, and the first page of each is named before the
dispatch (`Memory::named_in_upload`). The scan read from the named block to
the end of the run of taken blocks, so it read the stale tails of earlier
uploads and the allocations behind, under the module's mutex, on the threads
that translate lists. Now (5a6b3a5) `upload::block` answers the one
allocation that holds the address and the bytes it asked for, and the scan
runs once per list and allocation. Time per frame over all threads:

| line | B (C) | F |
|---|---|---|
| naming memory in upload buffers | 12.94 (8.91) ms | 0.10 ms |
| root views | 14.55 (10.15) ms | 1.20 ms |
| binding | 17.85 (11.70) ms | 3.60 ms |

That is thread time given back on the translating threads, not frame time.
"in structures the builder's calls named" stayed 0 and the pages found empty
were 110 a frame against 117. Open: in F the accesses lost below 4 GiB were
155 to 245 a frame, and 450 to 570 after title memory reached its page cap 70
s into the world, against 12.0 in B; D (victory-nvidia-play-20261128-023715-3252,
the same build as F, 77 s of world) had 32 to 61. Whether the narrower scan
(neighbouring allocations' structures are no longer named ahead) or the
stretch of play caused it, these runs cannot tell. The same 16:9 run with the
build before it (3ded815) settles it.

## The hardware path (DXR structures and inline ray queries)

Whether the host's ray-tracing hardware can take over part of the work,
weighed against the title's own design above (before `VICTORY_RT_HW` was
built; what was built is below, "The card's ray tracing cores"):

1. **The node test cannot be handed over by itself.** The title's programs
   call the console instruction for one node they pick and run the stack
   themselves. DXR has no call that tests a ray against one caller-supplied
   node: a ray query walks a whole structure of the host's own, opaque
   format. The emulated node test has no hardware counterpart to swap in.
2. **A hit has to come back as a title node.** The instruction returns only
   distances and barycentric numerators (or child pointers); each trace
   program keeps the hit node's pointer and reads the console bytes behind
   it: its own data in the bytes of a triangle node's unused vertices, and
   the instance node above it (`crates/victory-shader/src/bvh.rs`). A
   hardware hit would have to be mapped back to a title node, so the title's
   structures would still be needed.
3. **The title's builder keeps running either way.** The title reads
   compacted sizes back and allocates by them on its CPU; a DXR structure
   would be a second set beside the title's, not a replacement, built from
   the geometry the calls describe (the dynamic one) and, for the static
   world, from the geometry its unpackings name (whether that reads as
   Direct3D's is open, see above).
4. **The measured split.** The builder kinds cost the card 1.10 to 2.60 ms a
   frame (C, F, B), the walking dispatches 11.30 to 20.63 (B, F, C; in F
   18.36, seven times the builder kinds). A hardware traversal could only
   touch the latter.

Verdict, by those numbers: trace is the larger share, but a hardware
traversal that replaces the title's fits only a trace that needs no hit
record, and of those only visibility-only shadow traces (any hit ends the
ray, nothing is read behind it) were seen. In the dorm (timing run light-13,
"Known gaps") shadows were 1.6 of 24 ms of traces; the large ones
(`RaytraceVBuffer` 7.9, the screen probes 6.4, the irradiance cache 3.5)
read what was hit and need the title's own traversal. So replacing walks
saves at most about 1.6 ms a frame now.

`VICTORY_RT_HW` does not replace them; it goes around points 1 to 3. The
card's trace only tells each recognised walk where its nearest hit can be,
and the title's own walk, started just short of there, still ends on a
title node; the DXR structures are a second set, mirrored from the title's
builder calls, while the title's builder keeps running. So it reaches every
recognised walk, the large ones too, and what it saves is the box tests in
front of the nearest hit. How much that is has not been measured (it was
built, not yet run in the game).

The next step is correctness: the compacted-size race (docs/bug-journal.md),
behind the accesses lost below 4 GiB. The interposer has the prebuild size at
the call; the prebuild size stored early (`VICTORY_BVH_SIZE_EARLY`, run C)
was found in the slot by only 60 % of the copies and made the losses worse,
so first what takes the value out of the slot before the copy is found, then
the title is given a compacted size that is known on the CPU at the call. A
builder of our own is where that size comes from: its layout fixes its size
from the inputs, so it can be written at the call instead of by the card a
frame later. The builder kinds are too small for one to win card time; its
case is that size (the hardware path did not need one: it mirrors the
title's builds into DXR structures of the host's).

## The structures (from dumps of the arenas, `VICTORY_MEMORY_DUMP`)

- Header, 64 bytes: dword 0 the version 6 in the low half and marks in the high
  (0x8000 bottom level, 0x4 compacted, 0x2 rehydrated, 0x100 still packed),
  dword 1 the size in 64-byte nodes, 3 the number of elements, 4-9 the bounds,
  10 the offset of the box nodes, 12 the root's node pointer, 13 the offset of
  the elements, 14 the offset of the parent table (from the header; the static
  ones' index counts the leaves too, so it is negative).
- An instance is 128 bytes at the top level's offset 13: a 3x4 matrix in dwords
  0-11, id and mask, flags, the root pointer (bit 30 set for static ones), the
  bottom level's address in 256-byte units. Read off the walks: they load
  dwords 12-15 (id and mask, the hit-group contribution and flags, the root
  pointer with 0x3fffffff for none, the bottom level's base) and put the ray
  through the 12 floats at bytes 64-111.
- What the title hands a top-level build is not that: it is Direct3D's own
  64-byte instance record (`D3D12_RAYTRACING_INSTANCE_DESC`: a 3x4 matrix,
  id and mask, contribution and flags, the bottom level's title address as a
  plain 64-bit address; `crates/victory-gpu/src/rt.rs` `InstanceRecord`),
  which the title's builder turns into the 128-byte nodes.
- The static world's structures are shipped **packed ("dehydrated")** and
  unpacked in place, once, by DecompressHeader, Box32/Box16Rehydration and
  LeafRehydration when they have been streamed in (3,000 in the opening).
- Dynamic ones are built, their compacted size read back by the title from a
  small buffer, and copied to a place of that size.

## How title memory by address is held (`memory.rs`)

Pages of 64 KiB in arenas on the card, whole title buffers in their own copies,
pages with small title buffers as windows of title memory. The module's
comment has the rules. In short: what the builder stores stays on the card
(only small title buffers it was given to write come back); a packed structure
goes up whole when the builder comes to it; title buffers take its stores only
after it was given them as an unordered access view.

| variable | does |
|---|---|
| `VICTORY_BVH_BUILDER=1` | the builder's stages run |
| `VICTORY_BVH_FENCES=0` | no fences around the builder's buffer atomics (beloooo's 72e748ea has them too) |
| `VICTORY_BVH_SIZES_WAIT=1` | submissions that ask for structures' sizes are waited for (off: no help, slow) |
| `VICTORY_BVH_BOUNDS=0` | the builder's accesses are not bounded |
| `VICTORY_BVH_TRACE=1` | logs what sizes are asked, when they came, and the copies (diagnostics) |
| `VICTORY_BVH_QUARANTINE=1` | nothing it stores comes back to title memory |
| `VICTORY_MEMORY_CARD_MB` | the most of it on the card (4096) |
| `VICTORY_MEMORY_DUMP=<folder>` | a file `go` there writes the arenas out (diagnostics) |
| `VICTORY_UPLOAD_LOW=0`, `VICTORY_LENT_HEAP=0` | lists' upload memory above 2^40, no view heap for lists without one, as before |

Every ten seconds the log has a line "title memory by address: ..." with pages,
dispatches, faults and what came.

## The card's ray tracing cores (`VICTORY_RT_HW`)

`VICTORY_RT_HW=1` (or `on`), with `VICTORY_RT_NATIVE=1` and a card of ray
tracing tier 1.1; the F1 row **RAY TRACING HARDWARE (RTX)**, OFF, ON or
CHECK (SLOW), next to RAY TRACING NATIVE. Read at start: the translator is
told at device creation, and its answer keys the shader cache. Without
`VICTORY_RT_NATIVE` or the tier it says so once and the walks stay
emulated. Off, nothing is built or bound and every program translates byte
for byte as before.

What is built (`crates/victory-gpu/src/rt.rs`, hooks in
`crates/victory-hle/src/modules/bvh_builder.rs`):

1. **Bottom levels.** Each bottom level the title builds or updates is built
   again through DXR right after the title's call, in the same list
   (`list::external`), from the same geometry descriptions (one layout,
   `rt::GeometryDesc`, Direct3D's 56 bytes). Updated in place only over ours
   of the same flags and shape, else rebuilt. Unpacked statics are built
   from the geometry their unpacking names, keyed by the bytes their packed
   header says they take unpacked (statics ship compacted; the builder's
   size of a fresh build would reach over their neighbours), 256 bytes when
   the header is not there yet; one refused for room waits and is tried
   again, 32 a call, but never where the same call builds. A static from
   that queue, and a bottom level moved to new memory of ours, are named by
   top levels only 8 frames on (until then a top level naming them gets the
   veto): no build of the title's orders theirs ahead of a list on another
   thread. A compaction moves ours, a clone clones it,
   any other copy lets it go. A refusal (by reason: unread, boxes, index or
   vertex format, stride, alignment, no host copy, no room, ...) leaves
   nothing of ours at the address.
2. **Top levels.** Every top level the title builds or updates gets one DXR
   build into a fixed slot of its own (16 slots, each as large as 32,768
   instances). Its 64-byte records are read where they lie in the list's
   upload memory, which only the title's CPU wrote before the call (records
   anywhere else get the veto: a list not yet submitted, or the CPU after
   the call, may still write them) and written into the instance ring in one move, each
   bottom level swapped for ours. On any refusal, or an instance that can
   be hit naming a bottom level we lack, the slot gets the **veto** instead:
   a top level of one procedural box over everything, made once, whose
   trace answers "something at 0" and so bounds nothing.
3. **The slot table** (root SRV t251, 16 rows of start, length and a traced
   mark) and a run of 16 views of the slots in each view heap (host word
   0x107). A row says traced only 8 frames after the slot's first recorded
   build, while every build since was recorded and the last is under 7
   frames old, so no list still to run traces stale or freed memory.
4. **Memory**, made on a worker of its own (`victory-rt-memory`) from
   device creation, never waited for by the title: pools of 64 MiB (4 at
   first, more when short, up to 8 GiB), 8 scratch and 8 instance regions,
   the slots and the veto. Memory is freed 8 frames late; a structure is let
   go for room only once no top level has named it for 8 frames, built ones
   before statics.

What the walks do (`crates/victory-shader/src/emit/walks.rs`, `lower.rs`,
`intersect.rs`):

- A program's walks are found before it is lowered (the two shapes above,
  on the lane's own control flow). One not recognised is refused with a
  reason and stays emulated, as is one whose lowering fails.
- At a node test in world space the node's title address is matched against
  the slot table. Once per walk and ray, the walk traces that slot's DXR
  top level inline (FORCE_OPAQUE, every instance, from 0 to the ray's
  extent; the veto committed at 0; a ray whose origin or direction is not
  finite, whose direction is zero or whose extent is not above 0 is not
  traced). A triangle hit at `t` gives the walk a start, `t - t/4096 -
  1/1024` (`crate::bvh::hw_start`), kept per lane with the slot.
- **The title's own walk still runs, shortened to start there.** Its box
  tests, the bottom levels' too, take the start as their floor instead of 0
  (with the title's own entry distances, so the same children are kept in
  the same order); its triangle tests are untouched. The hit it ends on is
  the title's own, bit for bit: the same instance, primitive, barycentrics,
  distance and facing. The cores save the boxes in front of the nearest
  hit, not the walk.
- A miss of the card's bounds nothing: on the 5090 the card leaves out rays
  exactly on a mesh's outer border that the console counts as hits
  (`emit/rayquery_tests.rs`).
- The wave walks' bottom levels read the start their top level's trace
  left; they never trace.
- Bound at dispatch (`draw.rs`): our table and views, or a table of no
  slots (nothing traces, the walk is as before) while the memory is not
  ready, the structures were turned off or the heap has no run free.

Each translation's log line says where its walks run (`ray_tracing=` none,
hardware with the walk count, or emulated and why). The device line says
`host ray tracing: tier T, hardware walks B`. The ten-second line (`ray
tracing (VICTORY_RT_HW), per frame ...`, or the end of the
`VICTORY_BVH_STATS` line) gives the card's time by kind, ours as `hw
bottom` and `hw top`, the trace time by program (`#` and the last 15 digits
of its hash, `hardware` for dispatches given our slots while some traced
row holds a top level built whole, `emulated` for the rest: the table of
no slots, or rows all held, stale or the veto's), and the hardware clause: bottom levels built, updated, refused by
reason, statics, copies, memory held; top levels whole or vetoed by reason;
slots; walk dispatches bound to the slots or to none.

**Check mode** (`VICTORY_RT_HW=check`, CHECK (SLOW)): the walks trace as ON
but never begin past the origin, and count by program into a buffer of
16 KiB of mapped card memory held for the run (root UAV u251, 64 bytes a
program, 256 places): traces, misses and vetoes; walks that found no slot;
the title's own triangle hits, those nearer than the start the walk would
have had, and those in a walk whose trace missed; and traces of another
slot within one walk. Counts are 64-bit, added up over the wave and added
once a wave. They are never zeroed: every ten seconds the CPU reads them
where they lie and takes away the last read. One line a program:

    ray tracing hardware check #key: traced T (missed M, vetoed V), walks with no slot U;
    the title's hits C, before the bound B (x of them), on a miss O (y of them); slot changes in a walk S

`before the bound` and `slot changes` must be 0 for every program; `on a
miss` measures the border rays the card misses. Neither ON nor off emits or
binds any of it.

Open, for the first run:

- Whether the statics can be mirrored at all: their geometry has to read as
  Direct3D's (`statics ... plausible P, unread U` on the `VICTORY_BVH_STATS`
  line, which runs without `VICTORY_RT_HW`). A top level that names a
  static we lack is vetoed (`bottom levels missing`).
- A bottom level of ours built again, moved or written over (a copy, a
  top level built in its memory) leaves every slot whose last build named
  it untraced until the next build into that slot is recorded, so a walk
  is never bounded by the old geometry; a title that rebuilds a bottom
  level without the top level over it runs those walks emulated meanwhile.
  A top level built where another slot's stood spoils that slot at once.
  Ours whose own build may not have run yet (a retried static, one moved)
  is never cloned, updated or built over in place.
- A triangle grazing a mesh's border nearer than the card's hit could be
  passed in a closest-hit walk; check mode's `before the bound` counts it.
- The cost: outside check mode a walk reads the 16 rows once, at its first
  node test (the top level's root); traced or not (no row held the root,
  or its ray could not be traced), its later node tests, the bottom
  levels' too, read only the lane's slot and start.
- Replacing whole walks (pointers rebuilt from DXR's indices) is a later
  step, to be measured program by program.

## Known gaps

- Dynamic structures overlap each other (8 of 65 good in run light-10, 48 of
  275 in light-15). Part of the cause, run light-11's trace (`VICTORY_BVH_TRACE=1`): the title asks for a new
  structure's compacted size, reads it one or two frames later without looking
  whether it is there, takes memory of that size and has the structure copied
  into it. Our submissions land up to two frames late; the title read what the
  slot held before, another structure's size, and the copy wrote over the
  neighbours. Waiting for a submission that asks (`VICTORY_BVH_SIZES_WAIT=1`)
  did not mend it and costs some 20 ms a frame (light-15): the title asks in
  every frame, and what it read was as old as before. Open. Still open
  on 11-27: the size written early did not close it ("The size written
  early", above), a build that names no size slot now lets go of its
  address's old one (fc48f9c), and F still lost 155 to 570 accesses a frame
  below 4 GiB. fc48f9c let go of the slot at in-place updates as well (F made
  64 a frame, each naming none), so a compaction that came after one found
  no size and its copy held the 4 MiB guess: 64 pages a copy, one likely part
  of F's pages and losses. Updates in place keep their slot now; F's run is
  to be made again on that.
- What a structure that was written over says of its size sent the builder's
  copy of it through gigabytes of other structures; bounded now
  (`VICTORY_BVH_BOUNDS`). Pages touched that are not there: 2,500 a frame
  before, 90 after (the dorm).
- The card's time in the dorm with the builder (timing run light-13, title's
  commands 84 ms): `CopyForBVHUpdate` 13.3 ms in 63 dispatches (before the
  bound), traces 24 ms (`RaytraceVBuffer` 7.9, screen probes 6.4, irradiance
  cache 3.5, primary probes 2.3, shadows 1.6).
- Captures made on 2026-11-25 (builder on or off) hang the card in a replay
  (cause unknown; do not try). Not retried with `VICTORY_RT_NATIVE=1`.
- Five shadow-mask trace programs do not translate (a structure's address out
  of a descriptor picked from the heap by a computed index: the host would have
  to give a table of addresses by slot). The title did not create them in any
  run so far.
- An access to a page that is not there is lost (a read gives zero, a store is
  dropped). Pages are kept for the run, except those only a packed structure
  has, up to 49,152 (3 GiB, `MOST` in `memory.rs`); past it others read
  zeros. In F the pages went from 12,271 at world entry to 47,958 in 61 s and
  the cap was reached 70 s into the world ("no more pages are taken"); B took
  5,319 pages a minute, C 2,779, and neither flattened in its 65 to 75 s.
  There was no fifteen-minute run. Since then a page is also given back when
  the title frees or decommits the memory under it (its `VirtualFree`, at the
  next frame's first look; "pages given back" on the memory line). Not run
  yet: whether the title's frees are what keeps the count growing is for the
  next run's line to show.
- The native path's picture was not compared with anything in these runs:
  the logs say what was built and traced, not whether the light is right. No
  21:9 or 32:9 run with it reached the world.
- Not publicly documented, and assumed: the instruction's rounding, the order
  of two boxes entered at the same distance, and the result for a ray exactly
  through an edge.

## Without rays: the stand-in (`crates/victory-gpu/src/ambient.rs`)

Without structures every ray misses. The title's program that resolves the
diffuse light of its screen probes (`CS_ScreenProbes_TemporalResolve_*`, list
184 of a frame) then leaves the sky's light outdoors, nothing indoors, and in
blocks of tiles what the probes' memory held. `VICTORY_AMBIENT=<share>` raises
it to an estimate right after that program: the title keeps, for its own screen
traces, the light visible surfaces send out (`CS_CacheScreenSpaceRadiance`,
1280x720, the frame before); its mean in 64x36 cells is gathered at 160x90
points, each cell weighted by the share of the surroundings it covers, as a
directional value; each pixel takes it between the points by depth, with its
normal and a shade in creases. So level and tint follow the hour, the room and
its lamps. What the program left counts up to four times the estimate.

Where it can be put, and the crease shade, are beloooo's (VIctory-Belobug-AMD
06031237, 4f45ab88, cd9f78ce); `VICTORY_AMBIENT=constant:<level>` is that
fork's constant.

| variable | does |
|---|---|
| `VICTORY_AMBIENT=<share>` | the estimate, 1 all of it (unset: the title's own) |
| `VICTORY_AMBIENT=constant:<level>` | the same light everywhere |
| `VICTORY_AMBIENT_SHADE=<strength>,<metres>` | the creases (1,0.6) |
| `VICTORY_AMBIENT_AIR=<multiple>` | what the air scatters is bounded by a multiple of the light around (off: the brown veil in the day room stays with it, light-14) |

It is off while the builder runs.

## Where to look

- `crates/victory-shader/src/bvh.rs`: the reference for the node test.
- `crates/victory-shader/src/emit/lower.rs`: the lowering of the two
  instructions and of memory by address (`Lower::memory`).
- `crates/victory-shader/src/resource.rs`: address tracking for descriptors
  and raw addresses.
- `crates/victory-gpu/src/pipeline.rs`, `draw.rs`: the builder rule and the
  host side of root views and title memory; `draw.rs` also binds the hardware
  walks' slot table, views and check counts.
- `crates/victory-gpu/src/rt.rs`: the hardware's structures, slots, memory
  and check counts (`VICTORY_RT_HW`).
- `crates/victory-hle/src/modules/bvh_builder.rs`: the title's seven
  builder calls, the stats line and the hooks that mirror them.
- `crates/victory-shader/src/emit/walks.rs`: the walks found;
  `emit/intersect.rs` (its module documentation): the bound and check mode
  in the lowered walks.
