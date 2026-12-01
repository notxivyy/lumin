# Windows memory troubleshooting

If the menu works and the game closes during the first scene load, check
Windows' **Committed** counter in Task Manager under **Performance > Memory**.
It shows current system commit and the limit. Free physical RAM can remain
while committed memory is near its limit. A Windows page file raises that
limit. See [Microsoft's page file guidance](https://learn.microsoft.com/en-us/troubleshoot/windows-client/performance/how-to-determine-the-appropriate-page-file-size-for-64-bit-versions-of-windows).

## Check the failure

In Event Viewer, check **Windows Logs > System** for **Resource-Exhaustion-Detector,
event 2004** near the exit. In the VIctory log, look for `memory allocation of`
or `left to commit`. An application error with `0xc0000409` needs context:
the allocation failure and the system event can identify a Rust out-of-memory
abort. For GPU pressure, check **Dedicated GPU memory** and **Shared GPU memory**
under **Performance > GPU**, and compare them with the application's log.

If commit is near the limit and paging is disabled, open `sysdm.cpl` and go to
**Advanced > Performance Settings > Advanced > Virtual memory > Change**.
Enable **Automatically manage paging file size for all drives**, restart Windows,
and check that the file is active:

```powershell
Get-CimInstance Win32_PageFileUsage | Select-Object Name, AllocatedBaseSize
```

Repeat the same load after restarting. Keep the first and second run's commit
and GPU memory readings so the effect can be checked.

## Optional file backing for title pages

`VICTORY_FILE_BACKED_PAGES=1` opts into temporary sparse files for the title's
physical-page pools on Windows as well as Wine. The default remains pagefile
backing. Files live outside the repository, under `<cache_dir>\physical-pages`
unless `[paths].physical_pages_dir` names another directory. They are uniquely
owned and deleted when their last section owner closes; another process's
files are never reused or removed.

The title's aliases still share the same pages. Real files provide their
backing instead of reserving system pagefile commit for those pools; this
does not remove the layer's separate host buffers or shader-compiler memory.
Files carry `FILE_ATTRIBUTE_TEMPORARY`, which lets Windows avoid disk writes
while sufficient cache memory is available. See [Microsoft's CreateFileW
caching documentation](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-createfilew#caching-behavior).
File-backed pools stay excluded from native GPU heap imports.

Compare the same saved scene and shader-cache state with the switch at `0`
and `1`; record both system commit and frame times. An allocation/aliasing
test alone is not an in-game performance result. Keep shader settings the
same when preloading: `victory preload <dump-folder> --all --jobs 2` translates
discoverable containers and warms every recorded pipeline, including ones
outside the earlier-run used list. Pipeline combinations the title has not
recorded can still compile on first use.

After translation has finished, `victory warm --library --jobs 2` resumes the
driver warm-up and stores loading and slow pipelines in the host library
without repeating the archive translation pass. It keeps the same shader
settings and cache directory as the run being prepared.

## Optional file backing for renderer buffers

`VICTORY_CARD_CPU_FILE=1` lets Windows back the CPU copy of buffers of
1 MiB or larger with temporary files. It applies when the GPU has a separate
resource, submissions take their own upload snapshot, and the upload checker
is off. The files live in the Windows temporary directory and close when
the corresponding buffer is released. Allocation failures fall back to the
ordinary allocator.

The log line `CPU mirrors backed by temporary files` reports the live MiB
and allocation fallbacks. Compare commit headroom, pipeline deferrals and
frame times in the same scene. Windows can write dirty mapped pages to disk
under pressure, which can affect streaming.

## A starting profile for 8 GB GPUs

Start with the Series S profile and frame generation disabled to keep the
initial test small. The following command uses the title's upscaler and a
30 FPS cap. Check the startup log's `console` and `switches` line, since saved
F1 preferences can override launcher options.

```powershell
.\target\release\victory.exe play 'D:\Games\MyDump\game_scarlett_master.exe' --series-s --dlss off --no-framegen-ready --fps 30
```

On a card with 4 GB or less, also set `VICTORY_CARD_ROOM_FOR_TARGETS_MB=768`:
the 3,072 MiB default is never released on Series S, where the targets stay
under 1.5 GiB (see *On a 4 GB card* below).

## Reproduction on 32 GB RAM and an 8 GB RTX 3060 Ti

On Windows 11 with NVIDIA driver 617.14, the Series S configuration above
reached the menu, then exited while loading the first scene. Windows logged
event 2004 before the exit. The system commit limit was 32,686 MiB, with no
active page file. A retry with two pipeline workers reached 32,647 MiB of
system commit while 7,620 MiB of physical RAM was still available. Its next
reported failure was a 2,228,240-byte allocation. Turning off `VICTORY_THIN`
and setting `VICTORY_JOIN_PARTS=1` also reached the commit limit and exited.
The last in-process report before the original exit showed approximately
1,380 MiB of local GPU memory used against a 7,256 MiB budget.

After enabling automatic paging and restarting, Windows reported an active
2,048 MiB page file and a system commit limit of 34,734 MiB. With two pipeline
workers, the same build loaded past the previous crash point and reached the
opening cutscene with audio and subtitles. The highest sampled commit was
30,716 MiB, leaving 4,018 MiB available. The restart also reduced background
commit, so the run measures the combined effect of the restart and paging.

The 3D picture remained black during the observed cutscene. The log reported
over 1,200 pipelines pending and a texture queue blocked by its VRAM budget.
In one sample, 1,815 MiB was reserved for future render targets, while the
driver reported about 4,844 MiB used out of a 4,923 MiB local budget. The run
ended when the window was closed. This result verifies progress past the
allocation failure. Rendering in the cutscene still needs testing.

### Follow-up on the invisible scene

The same checkpoint, with two pipeline workers and frame generation off,
gave these results during the opening cutscene:

| Configuration | Observed result |
| --- | --- |
| Original Series S path after warming 1,561 recorded pipelines | Black picture with subtitles |
| DLSS Balanced, with its own cache | Black picture with subtitles despite successful DLSS dispatches |
| Internal upscaler from #68, default 3,072 MiB target reserve | Black picture with subtitles |
| Internal upscaler, 1,536 MiB target reserve | Black picture even after the unused target reserve went to zero |
| Internal upscaler, 1,536 MiB target reserve, `VICTORY_THIN=0`, `VICTORY_JOIN_PARTS=1` | 3D street scene visible, with dark areas and the texture queue still waiting for room |
| DLSS Balanced, 1,536 MiB target reserve, `VICTORY_THIN=0`, `VICTORY_JOIN_PARTS=1` | Black picture returned. DLSS dispatches continued to succeed |

The internal-upscaler runs with the smaller reserve used the same build and
save, with a cache that warmed between runs. Synchronous recording is a
candidate for reproducing visible output; the test does not isolate it from
that cache history. The Windows commit peak in the visible run was about
32 GiB. The texture queue still reported pressure and later gameplay remains
unverified.

## On a 4 GB card

Measured on a laptop RTX 3050 (4 GB of local memory), 24 GB of RAM, Windows 11,
NVIDIA driver 621.24, the panel on the discrete GPU, with the released build:
Series S, DLSS Performance, frame generation off, ray tracing off, and no
setting changed but the two below.

The targets hold 1,170 to 1,418 MB here, and the release test is
`targets >= most / 2`. At the 3,072 MiB default half is 1,536 MiB, so the test
never passes and the reserve stays at 1,654 to 1,902 MB of a 2,624 MB texture
budget. With `VICTORY_CARD_ROOM_FOR_TARGETS_MB=768` and
`VICTORY_CARD_ROOM_FOR_TARGETS_SETTLE_MS=8000` it reads 0 MB once the targets
settle, and the line moves to the textures.

That does not empty the queue on this card. About 19,500 slots waited either
way, "in use" ran about 500 MB above the DXGI budget (3,516 MB against
3,015 MB, 143 MB free), and the frame took 272 ms on the GPU at 5,060 draws,
about 2.3 frames a second. Late in the run, sunlit surfaces washed out to
white, as in the 8 GB session on
[report #609](https://github.com/trustno1-coder/VIctory-NVIDIA/issues/609).
The two runs saw different scenes, so their pictures are not an A/B of the
reserve; the room lines are.

A black cutscene has two causes worth telling apart. While 935 host pipelines
were still being made, the log reported 400 to 1,685 draws a frame dropped for
want of one, and the picture was black with subtitles; at 0 pending, about five
minutes later, the geometry drew. That resolves itself. A texture queue with no
room draws the geometry untextured, and needs the reserve released.

## Related work

- fxceless reports a similar allocation abort during a scene transition with
  32 GB RAM and a 16 GB GPU. An open proposal throttles pipeline workers and
  pauses speculative prewarming as commit headroom falls.
  [Report #771](https://github.com/fxceless/victory-fork/issues/771),
  [proposal #777](https://github.com/fxceless/victory-fork/pull/777)
- A VIctory-NVIDIA report on a 16 GB RAM machine found pressure on shared GPU
  memory. The author used CPU-mapped VRAM for some buffers. The launcher work
  was later made opt-in and predates the current foxhound base.
  [Report #6](https://github.com/trustno1-coder/VIctory-NVIDIA/pull/6),
  [follow-up #8](https://github.com/trustno1-coder/VIctory-NVIDIA/pull/8)
- DexNom reports a repeatable game breakpoint after reaching the world on a
  different 8 GB GPU. Matching the failure signature helps separate that
  issue from Windows commit exhaustion.
  [Report #104](https://github.com/DexNom/VIctory/pull/104)
- Two open proposals on VIctory-NVIDIA address the Series S upscaler and the
  VRAM kept for future render targets. Both can be evaluated separately from
  Windows paging.
  [Upscaler #68](https://github.com/trustno1-coder/VIctory-NVIDIA/pull/68),
  [render target reserve #76](https://github.com/trustno1-coder/VIctory-NVIDIA/pull/76)
- Another tester saw missing character geometry that returned with `THIN`
  and `JOIN_PARTS` disabled on a different GPU.
  [Recording mode #66](https://github.com/trustno1-coder/VIctory-NVIDIA/pull/66)

## Buffer readback granularity

`VICTORY_CARD_PIECE_KB=4|16|64` selects the GPU hash and readback unit for
card-local buffer copies; unset or invalid keeps 64 KiB. Windows mapping,
CPU write-watch and snapshot units remain 64 KiB. Smaller GPU units avoid
fetching neighbouring unchanged bytes when a shader makes sparse stores
inside a broadly declared UAV range. Changed units still land before their
CPU observers proceed, including the check for a fetch caught between GPU
writes when `VICTORY_FETCH_CHECK=1`. The relay keeps the GPU pieces separate
for this check and combines contiguous transfers into one copy command.

The result and batch-job rings retain their original byte coverage to avoid
introducing waits when the smaller units increase their entry count. The
16 KiB option adds 9 MiB of ring storage; 4 KiB adds 45 MiB. Per-buffer hashes
take 16 bytes per unit, with boundary padding. Dense GPU writers may prefer
larger units: smaller transfers trade against more groups, hashes and flags.
Measure both traffic and frame time before choosing a profile.

The hardware checks need no title files. In a process of their own, set
`VICTORY_RELAY=2`, `VICTORY_RELAY_COPY=1`, `VICTORY_THIN=0`,
`VICTORY_BUFFERS_AHEAD=0` and the unit to compare, then run:

```text
cargo test --release --locked -p victory-gpu --lib sparse_gpu_writes_fetch_only_changed_pieces -- --ignored --nocapture
cargo test --release --locked -p victory-gpu --lib dense_gpu_writes_keep_cpu_neighbours -- --ignored --nocapture
```

The checks declare a 32 MiB buffer writable, make known GPU stores, then make
disjoint CPU stores both within a fetched unit and elsewhere in the same
console page. They verify the final bytes and exact readback byte count. The
dense control changes almost every GPU byte; it must still fetch the full
buffer at every granularity. WARP and hardware compare tests also check the
single and batched shaders, hashes and change-back detection at all three
units. These synthetic checks measure coherence, not gameplay FPS.
