# What was learned on the RX 7900 XTX (2026-11-23 to 2026-11-25)

One PC: i9-12900K (8 fast cores, 8 slow ones, 24 threads), 64 GB, Radeon RX 7900 XTX
24 GB, Windows 11, 1440p, Series X profile. Figures are of diagnostics builds with a
screenshot a second. Scenes are not the same from run to run, so read differences
under about 5 % as nothing. What a switch does is in the comment where it is read.

## Where a frame goes

Median of whole runs, same part of the prologue: 280 ms, then 124, 103, 75, now 46-65.
On the water (first boat mission) 46-53 ms.

The title needs 33 ms. Of a 55 ms frame on the water:

- **The thread that prepares submissions: 48 ms.** It is the wall. Steps of the lists
  18 (refreshes of host copies 10), steps done on the card 7, waiting for descriptor
  records 6, asking the write watch 5, copies in the card's memory 4, the title's bytes
  under shader writes 4.
- **The card: about 41 ms busy**, the next wall.
- **List calls: 36,000 a frame, 230 ms of work** spread over eight threads. In a street
  chase 67,000 calls and 430 ms.
- Descriptor records copied as plain bytes: 400,000 slots looked at, 40,000 mirrored a
  frame, most of them empty.
- Landing what shaders wrote: 16 MB a frame put as dwords, on a thread of its own.

## The one idea behind most of it

On the console the CPU and the graphics processor share memory. Here they do not, so
everything one writes and the other reads must be noticed and moved. Every large cost
is one of four: **noticing** writes of the title (write watch, guards), **noticing**
writes of shaders (hashes on the card, compares on the CPU), **moving** them, and
**waiting** until an order is safe. Gains came from making each of them narrower
(dwords, not pages), wider (threads, AVX2) or later (on the card, behind the frame),
in that order of size:

| What | Frame before | after |
|---|---|---|
| Descriptor records of draws' tables left to the draws | 280 ms | about 124 |
| Our hash passes over card copies, 64 threads a piece | card 79 ms | 66 |
| Preparing on a thread of its own, refreshes and records spread | 103 | 75 |
| List calls written down and translated by eight threads (`VICTORY_THIN`) | 75 | 68 |
| Submissions joined, card steps, textures sent ahead | 68 | about 63 |
| Title bytes under shader writes compared with AVX2 on six threads | 14 ms of it | 4-7 |
| Stores into guarded memory looked at first, fewer guards reset | 69 ms of threads' time | about 6 |

(Each figure is from the run in which it was measured; they overlap and do not add up.)

## Faults found, and what they were

- **Boats sank, the sea plane went under.** The ocean's height and displacement maps are
  textures that compute passes write and the title's physics sample on the CPU. They were
  never brought back to title memory. Fixed by Geckomacabre's read-back as merged in
  fxceless/victory-fork f5c03f3b; on by default here (`VICTORY_TEXTURE_BACK=0`: off).
  With it the boat stays up through a whole run; without it sank in every one.
- **A device loss about every 16 minutes**: a page fault inside a texture made in the same
  tenth of a second. A slot showed it before its upload had run.
  `VICTORY_SHOW_AFTER=1`; none in the sessions since (likely fixed, not proven).
- **A rare lost write** (6 of 200 runs of a stress test): a view was mapped between our
  look at its guards and our lock, and views were opened one after another. None in 603
  runs after.
- **Blocky patches**: indirect dispatches cut at 65,535 groups.
- **Square holes and dashed edges in shadows**: pixel shaders that read their quad's
  neighbours with wave reads; on AMD helper lanes take no part in them.
- **Cube reflections too blurred, wrong materials**: DXIL's `Log` is base 2, and
  normalized buffer codes were one step off.
- **Every ray missed**: the dispatch flag that says counts are threads, not groups.

## Measured and not worth it

- Unordered early pipelines for everything (AMD's compiler crashed).
- Series S profile, smaller textures, a second drawing queue, `ASYNC_SUBMIT` off.
- Mapping pages on sixteen threads: no more pages mapped, frames longer.
- Scalar buffer loads four dwords a call (`VICTORY_SHADER_OPT=127`): no gain on this card.
- Wave sizes, fused multiply-adds, fast reciprocals, raw picked buffers, leaving out
  barriers: nothing to 0.1 ms each. Exact RDNA float rules (`VICTORY_RDNA_FLOAT`): 0.8 ms.
- Running the console's shader code natively on the card: the Windows driver takes no raw
  code, the two generations differ, and a Vulkan host layer ends at the same compiler. What
  is left to gain from shader code was guessed at under 1 ms.
- An on-screen panel of numbers (`VICTORY_PANEL`): it helps finding where a frame goes but
  costs some, so it is off and F3 shows it.

## What is next

1. The preparing thread: split what one submission does over two threads in a row; ask
   for the next submission while this one is sent; view the card's own buffers where fills
   copy them now.
2. The card: small buffers' copies in its own memory (`VICTORY_CARD_BUFFERS_MIN_KB=64`,
   after fxceless c36971b2; not measured here yet), and the passes that run for nothing
   without rays.
3. Stalls: 270-660 s of a session were full of frames over 200 ms, almost all while new
   pipelines were made. `victory warm`, and a quarter of the workers for the slow ones.
4. Outdoor flicker: suspected to be one bad indirect record that uses up its list's
   budget, so that every later draw of it is empty. The log's frame line counts them;
   `VICTORY_INDIRECT_REST=0` is the experiment.
5. Memory, 40-46 GB private: lists' allocators 9 GB, windows 7, uploads 4
   (`VICTORY_MEMORY_MAP=1` lists it).

## The other repositories, compared

Read up to 2026-11-25: Marvisak/VIctory, fxceless/victory-fork, DexNom/VIctory,
Belobug/VIctory-Belobug-AMD, FQY55kai/ZJOU-VICTORY. What was taken is in the history,
each commit naming its source. In short:

- Marvisak's commits hardly apply any more; nearly all of what they fix is here, often
  another way. Taken: nearest normalized codes, d16 views, shader model flags.
- fxceless: the base. Newest taken: texture read-back, small buffers on the card, hashes
  over a buffer's own bytes.
- DexNom: thread counts of ray dispatches, cube gradients, joined sparse ranges.
- Belobug: pipeline workers for screen passes, the ambient stand-in's idea, pipeline and
  constant buffer bookkeeping (romainhedouin).
- ZJOU: render targets not set again; some shader corrections are being looked at.
- Zeitad/VIctory-NVIDIA-MemoryStack (read 2026-11-27): one commit (397e584) porting three
  pieces of skornuta/victory-memory-stack (allocator trim, spare scratch trim, budget
  packing) onto upstream's .7. Upstream's own port of the same source, one commit later, is
  what this tree has, fitted to pooled preludes and with slot eviction, so no mechanism was
  taken. Taken as ideas: the memory sample line, the one-use guard for packed budgets, and
  an F1 row instead of its profile switch. Left: its launcher, its second cache and log
  folders (the cache does not move), its per-list prelude shape, and its defaults, which
  are unmeasured (its own README says the effect on memory and frame rate still needs a
  matched comparison).

The memory sample, on by default. `VICTORY_MEMORY_SAMPLE_S` (60 by default; 0 off; 1 to
3600) sets how often every build logs a `memory sample` line (search the log for those
words): the process's committed and physical MB, the card's MB and budget, lists and
preludes, and what each switch below has done since the start. The memory switches, all
off by default: `VICTORY_ALLOCATOR_TRIM=1`, or the F1 row
TRIM LIST MEMORY (LONG PLAY), gives lists and preludes new allocators when theirs are
`VICTORY_ALLOCATOR_TRIM_S` old (30; 5 to 3600), destroys idle pooled lists after that time
(`VICTORY_LIST_POOL_IDLE_S` sets it alone) and frees spare scratch: the switch for item 5
of "What is next" (lists' allocators). `VICTORY_BUDGET_PACK=1` (indirect budgets in slots
of shared buffers) and `VICTORY_SLOT_EVICT=1` (idle texture copies let go under card
pressure) are reached by `--set` only. To compare: two runs of the same place, with and
without the switch, and the committed MB and the fps lines read at the same marks.

Trial on 2026-11-27 (release build, windowed, 1440 with DLSS quality, samples every 10 s,
about 180 s in the world; a short run on a PC with a lot of memory, so it shows that the
switches work, not what they save under pressure). All runs reached world frames and none
logged a failure. At the last common sample, without the trim (A, 175 s): 38012 committed
MB, 15477 card MB; with the F1 row's setting (B, 181 s): 37086 and 15168, after 10859 list
and 2172 prelude allocators taken anew, 121 idle lists destroyed and 1074 MB of spare
scratch freed. Settled median 31.4 ms/frame for A, 36.0 for B; a repeat pair, cut short
when the window was closed by hand (64 and 130 s in the world), gave 39.8 with the trim
and 41.0 without, so the gap is the scene's run-to-run spread, not the trim. A stress run
(trim every 5 s and packed budgets) stayed stable, with 7 packed buffers in the world.
With the launcher's fast switches (DLSS performance, about 150 s in the world, same draws
in each: 4807 to 4853 a frame), none, the trim and packed budgets each gave no failure and
the same kinds of warnings. At about 145 s: none 37507 committed MB, 14761 card MB, list
scratch 790 chunks of 1074 MB; trim 36752 and 14692, list scratch 482 chunks of 300 MB;
packing 37257 and 14755, 7 packed buffers. A few minutes cannot show a long-session fix:
over hours, the committed MB and the list scratch MB of the `memory sample` lines should
level off with the trim and keep climbing without it.

# What was learned on the RTX 5090 (2026-11-27/28)

One PC: 32 logical CPUs, GeForce RTX 5090, one 5120x1440 239 Hz HDR display, Windows 11.
Release builds, read from the lines every run writes once a second; no new run was made
for this section. Two sets of switches:

- **The players' set**: `victory play` with the saved settings, DLSS performance, no
  rays (runs of 2026-11-28 02:23 and 02:27).
- **The ray-traced set**: `VICTORY_RT_NATIVE=1`, DLSS quality, Ray Reconstruction loaded,
  `VICTORY_LATE_WAIT=2` (runs of 2026-11-27 00:34, 01:16 and 01:41; 01:35 for the refusals
  only), and once through `victory play` (2026-11-28 02:33).

Numbers are medians of the in-game seconds (the submitting thread over 15 ms a frame),
per frame. The means are higher where the waits come in bursts.

## Where a frame goes

The card is not the wall: the thread that prepares submissions is. Its frame,
`preparing per frame, the submitting thread`: 27-30 ms in the players' set, 72-89 ms
ray-traced. In order of size:

| What | Players' | Ray-traced | Line |
|---|---|---|---|
| Waiting for flights after the card's steps refuse | 0.1 (mean 0.2-0.3) | 0.7-6.0 (mean 17-21) | `... waiting for flights` |
| Refreshes of host copies | 8.4-8.7 | 12.4-22.0 | `in the lists' steps (refreshes ...` |
| Copies in the card's memory | 5.2-5.4 | 6.9-10.5 | `... for copies in the card's memory` |
| Asking the write watch | 3.3-3.4 | 5.7-7.9 | `... asking the write watch` |
| Planning the steps done on the card | 3.2-3.4 | 6.1-9.1 | `... planning steps done on the card` |
| Title bytes under flights' writes | 1.4-2.7 | 4.3-6.1 | `... putting the title's bytes under flights' writes` |
| Copies and fills of the steps | 1.0-1.3 | 2.0-4.2 | `... copies and fills` |

Off the wall thread, `list calls translated by threads of ours (VICTORY_THIN)`: 42,000
calls a frame, 150-160 ms on eight threads in the players' set (3.6-4.0 us a call);
41,000-49,000 calls and 266-318 ms ray-traced (5.7-7.3 us a call).

The refreshes, `host copies' refreshes, per frame (VICTORY_REFRESH_SPLIT=1)`, players'
set: 41 MB of pages never taken before in about 935 runs, and 6,000 checks of 'nothing
new' that take 6 ms on all threads together. Each such check takes three locks of the
copy and the journal's shared lock.

The copies by kind. The split of `crates/victory-gpu/src/copystat.rs` (`copies per frame:
... title copies ... refreshes ...`) is compiled only with the `diagnostics` feature, so
none of these release logs has it. What a release log does show is the frame-rate line's
`preparing: copies ... textures ...; ... copying back ...`, medians of the same seconds:

| Kind | Players' | Ray-traced | Where it runs |
|---|---|---|---|
| Title memory into host copies (`copies`) | 9.5-9.6 ms, 46 MB | 13.1-25.1 ms, 44-47 MB | the submitting thread and its helpers; the refreshes above are most of it |
| Textures uploaded or detiled (`textures`) | 0.3 ms, 6-7 MB | 0.3-1.9 ms, 6-13 MB | the submitting thread |
| Copied back after a landing (`copying back`) | 5.6-6.4 ms, 0.9 MB | 9.6-11.8 ms, 1.0-1.2 MB | the relay's thread, beside the submitting one (`the relay per frame`: 9.4-19.0 ms landing in all) |

So of the card candidates, texture conversion and detiling is too small to move (under
2 ms a frame); the title copies are the refreshes ranked above; and the copying back is
off the wall thread, its time being the landings rather than the 1 MB. Vertex expansion,
comparisons of big copies and structure unpacking have no release line, so they are not
ranked here; a diagnostics run is what would rank them.

Planning costs 1.6-2.7 us a fill ray-traced (5.7 in the 01:35 run) and 0.9-1.2 in the
players' set, so it grows with the steps done on the card.

## What the waits are

A submission the card's steps refuse waits until the flights have landed: about 20 ms
each in the players' set, 85-150 ms ray-traced.
Pairing every second's refusals (`submissions refused by the card's steps, per frame, by
reason`) with that second's waiting:

| Run | Seconds with only "a copy at its place" | its share of the waiting | Seconds with only "too many steps" | its share |
|---|---|---|---|---|
| 00:34 | 88, 0.37 refused a frame, 44 ms | 96 % | 15, 0.23, 6 ms | 2 % |
| 01:16 | 91, 0.27, 41 ms | 66 % | 32, 0.55, 59 ms | 35 % |
| 01:41 | 67, 0.43, 37 ms | 94 % | 9, 0.58, 16 ms | 6 % |
| 01:35 | 17, 0.18, 27 ms | 98 % | none | 0 % |
| 02:33 (`victory play`) | 142, 0.23, 30 ms | 100 % | none | 0 % |

So the first reason, "a copy at its place in a list writes what it reads, or reads or
writes what it writes", carries the waiting; the step limit matters in one run of five.
In the players' set only the first reason comes up, and seldom (5 seconds of 128 and 14
of 139 with a refusal, 0.06-0.08 a frame).

## What was added, and what each is for

Every new switch is off (or at today's value) unless set, and has a row in the F1 menu.

- **Every refusal is counted by name.** With `VICTORY_PLACED_READS=1` the refusal "a step
  other than a fill done on the card reads what a copy at its place writes" used to print
  as "another reason". A new line splits the refusals for a copy at its place: those with
  no step done on the card behind the first such copy (at most what
  `VICTORY_PLACED_ORDER=1` takes) and those with one (the cut behind the copy's list, or
  `VICTORY_PLACED_READS=1`). This says which switch to try first.
- **`VICTORY_CARD_STEPS_MOST`** (12288; 49152 in the menu): the step limit. The card
  memory between the steps grows with it (16 MB at 49152), and copies times steps stays
  under today's worst case, so planning cannot run away. Judge it by the "too many steps"
  count and the waiting in a run like 01:16.
- **`VICTORY_PLACED_READS`, `VICTORY_PLACED_ORDER`** (UNTESTED in the menu): the two
  switches that answer the first reason. READS showed a character's skin as coloured
  noise in two runs before that case was refused; ORDER's case had never come up.
- **`VICTORY_REFRESH_SPANS=1`**: one refresh step per host copy between title writes,
  over the span of its ranges, instead of one per range. Same bytes in the end; a flush
  may read again unchanged bytes inside the span. The gain is bounded by the refreshes'
  share of the walks over the steps (about 5 ms a frame) and is not measured. Compare the
  `steps run by run_deferred` count with and without it.
- **`VICTORY_TARGETS_ONCE=1`**: a draw brings its targets and depth to their states once
  per list epoch, not every draw. The epoch moves at the first use of every texture, so
  it saves less than the draw count suggests. Diagnostics builds check every skip against
  the list's states and warn once if one was wrong. Judge it by microseconds a call in the
  list calls line.
- **Without a switch**: the host command signatures of indirect executions are kept per
  thread (4,900-7,300 askings a frame no longer queue on one lock), and descriptor writes
  go straight to a heap's host heap once it is there (11,000-19,000 a frame, no lock on
  the heap's waiting list). The signatures run inside the indirect executions, so the
  list calls line is theirs. The descriptor writes run on the title's own threads,
  outside that line: `descriptor writes mirrored to shader-visible heaps, per frame`
  counts those that went straight to the host heap (gathered per thread, 1024 at a time,
  so approximate) and those that still took the lock.
- **New lines** for what the frame line could not split: the five parts of planning
  (before choosing, choosing, finding what holds their bytes, recording, pointing the
  slots), the front refreshes' own clock against the threads' sums, the bytes under
  flights' writes in four parts (with `VICTORY_LATE_WAIT=2`), the kernel's written pages
  in the asking once a submission, the guards' blocks told written and how many of them
  rest open with no write known, and why parts were not prepared together (with
  `VICTORY_JOIN_PARTS` above 1).

## The card's walks (`VICTORY_RT_HW`)

- **A bottom level the title builds every frame never reached the card's top levels.**
  Ours not yet named (8 frames after a move to new memory) was never built over, so each
  of the title's builds moved it again and held it back another 8 frames: once moved it was
  never named, and every top level over it got the veto (4 of 5 world top levels, some 330
  instances each, in `victory-nvidia-play-20261128-100348-4400`). Since 23683a3 such memory
  is reused unless a retried static's, and the veto says why each instance has no bottom
  level of ours. Not yet seen in the world: the runs after it were all vetoed for
  `instances` first (docs/fork-ray-tracing.md, "The card's ray tracing cores").

## What is next

1. A trial of each switch against two runs without it, the same scene, through
   `victory play` with the whole switch set passed as `--set` lines (it clears every
   other `VICTORY_*` variable). A difference under the spread of the two baseline runs is
   nothing, and no default changes without one.
2. The first refusal reason: the split line above says whether ORDER or READS would take
   it; then find what the copy at its place is and do it on the card.
3. The refreshes and the write watch cannot be fixed at the cause from these lines; the
   new split lines are what make the next round exact.
