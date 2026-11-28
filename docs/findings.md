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
