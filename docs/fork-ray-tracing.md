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

## What the title does

The title's indirect light (probes, bounce, reflections) and the
shadows of its lamps and sun are ray traced. Without them, anything the sun
does not hit directly is black: interiors, the shadowed side of a face, rooms
lit only by lamps.

The title does not use a ray-tracing API:

- Traversal is ordinary compute-shader code: a per-thread stack in shared
  memory, and loads through raw 40-bit addresses of title memory.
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

So the host's own ray tracing (DXR) cannot simply take over: the traversal
loops live in 64 of the title's own programs and read the title's node
format behind every hit (below, "The hardware path"). The geometry is only
partly hidden. At the builder's calls the title does describe its dynamic
geometry and instances in Direct3D's own records: 56-byte geometry
descriptions with index format 53 (16-bit, typeless) or 57 and vertex format
6 or 16, every one of them read in runs B, C and F (none `unread`), and
64-byte instance records for the top levels. What it never describes as
geometry are the static world's structures, which ship packed in the
console's node format. This fork runs the title's builder and traversal as
translated shaders and emulates the one instruction.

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
weighed against the title's own design above:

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
   the geometry the calls describe (the dynamic one) and from triangles
   taken back out of the unpacked console nodes (the static world, which is
   never described).
4. **The measured split.** The builder kinds cost the card 1.10 to 2.60 ms a
   frame (C, F, B), the walking dispatches 11.30 to 20.63 (B, F, C; in F
   18.36, seven times the builder kinds). A hardware traversal could only
   touch the latter.

Verdict, by those numbers: trace is the larger share, but nearly all of it
cannot go to hardware. A hardware traversal fits only a trace that needs no
hit record, and of those only visibility-only shadow traces (any hit ends the
ray, nothing is read behind it) were seen. In the dorm (timing run light-13,
"Known gaps") shadows were 1.6 of 24 ms of traces; the large ones
(`RaytraceVBuffer` 7.9, the screen probes 6.4, the irradiance cache 3.5)
read what was hit and need the title's own traversal. So a hardware path
saves at most about 1.6 ms a frame now, and it is not the next step.

The next step is correctness: the compacted-size race (docs/bug-journal.md),
behind the accesses lost below 4 GiB. The interposer has the prebuild size at
the call; the prebuild size stored early (`VICTORY_BVH_SIZE_EARLY`, run C)
was found in the slot by only 60 % of the copies and made the losses worse,
so first what takes the value out of the slot before the copy is found, then
the title is given a compacted size that is known on the CPU at the call. A
builder of our own is where that size comes from: its layout fixes its size
from the inputs, so it can be written at the call instead of by the card a
frame later. The builder kinds are too small for one to win card time; its
case is that size, and owning the structures a hardware path would need.

## The structures (from dumps of the arenas, `VICTORY_MEMORY_DUMP`)

- Header, 64 bytes: dword 0 the version 6 in the low half and marks in the high
  (0x8000 bottom level, 0x4 compacted, 0x2 rehydrated, 0x100 still packed),
  dword 1 the size in 64-byte nodes, 3 the number of elements, 4-9 the bounds,
  10 the offset of the box nodes, 12 the root's node pointer, 13 the offset of
  the elements, 14 the offset of the parent table (from the header; the static
  ones' index counts the leaves too, so it is negative).
- An instance is 128 bytes at the top level's offset 13: a 3x4 matrix in dwords
  0-11, id and mask, flags, the root pointer (bit 30 set for static ones), the
  bottom level's address in 256-byte units.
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
  host side of root views and title memory.
