# lumin

An experimental Windows compatibility layer for Xbox Series executables, based on VIctory-NVIDIA and foxhound. The title’s x86-64 code runs natively, console APIs are implemented on Windows, and RDNA2 shaders are translated to DirectX IL.

## Download and run

1. Open [lumin releases](https://github.com/notxivyy/lumin/releases) and download the Windows x64 preview archive.
2. Extract it to a writable folder. Place `victory.exe` next to the executable from your own compatible Xbox Series game dump, or launch it with an explicit path.
3. Run `victory.exe`. Use **F1** for graphics and input settings.

The executable retains its upstream name, `victory.exe`. The supported title build used in local testing is v1.0.2.1. NVIDIA and AMD runtime components can be fetched through the program’s existing setup prompts.

```powershell
.\victory.exe play "E:\Games\Title\game_scarlett_master.exe"
```

Settings, caches, downloaded runtime components and saves use `%LOCALAPPDATA%\victory` by default. Existing installations share that location. For an isolated profile, set `VICTORY_HOME` to an absolute path outside this repository before starting.

```powershell
$env:VICTORY_HOME = 'E:\lumin-profile'
.\victory.exe play "E:\Games\Title\game_scarlett_master.exe"
```

## Status and measurements

This is an alpha preview. Frame pacing, rendering and compatibility still need work across scenes and hardware.

The previously benchmarked development executable measured the following over a two-minute prison walk on an Intel Core i9-14900KF, GeForce RTX 4090 and 64 GB RAM. Settings were Series X, 2560×1440 rendered to 3840×2160, DLSS Quality, ray tracing off and frame generation off.

| Measurement | Result |
| --- | --- |
| Average rendered FPS | 29.66 |
| Worst rolling second | 17.44 FPS |
| Worst rolling five seconds | 21.86 FPS |
| 95th percentile frame time | 53.54 ms |
| 99th percentile frame time | 121.13 ms |
| One-second intervals below 30 FPS | 57 of 120 |

These measurements describe that development executable. Later source changes require their own gameplay measurements. Each release’s notes identify the checks performed on its binary.

## Changes in lumin

- Corrected shader translation of loop-carried register joins in folded wave64 compute programs.
- Corrected VCC zero/nonzero branches in folded compute shaders, including SCC preservation.
- Reduced contention between descriptor workers by separating and distributing their locks.
- Packed small GPU hash tables into distinct aligned ranges, with owning references retained through submission.
- Batched residency requests for buffers prepared by the background worker.

The wider loader, console API implementation, DLSS integration, frame generation and graphics settings were inherited from upstream projects. See the [archived upstream guide](docs/upstream-readme.md) for detailed controls, configuration, troubleshooting and historical measurements.

## Build

Use Windows with the MSVC C++ build tools and the Rust toolchain pinned in `rust-toolchain.toml`.

```powershell
cargo build --release --locked -p victory
.\target\release\victory.exe --help
```

Build output is written to `target/release`. The [architecture guide](docs/architecture.md) describes the crates and rendering path.

## Report a problem

Open a [lumin issue](https://github.com/notxivyy/lumin/issues) with your release version, GPU, CPU, RAM, Windows version, console profile and graphics settings. Include reproduction steps and relevant log excerpts after reviewing them for personal paths or other private information.

Runtime logs normally appear under `%LOCALAPPDATA%\victory\logs`. `victory.exe config` shows the active data and cache paths. The [troubleshooting guide](docs/troubleshooting.md) covers common startup problems.

## Credits and licensing

lumin starts from a downloaded source snapshot. Its initial commit contains the imported source and local changes, and earlier upstream Git history is absent from this checkout.

- [VIctory-NVIDIA](https://github.com/trustno1-coder/VIctory-NVIDIA) and its contributors supplied this checkout’s base and NVIDIA integration.
- [foxhound](https://github.com/readmet3xt-lab/foxhound) supplied the underlying fork and many runtime improvements.
- [VIctory](https://github.com/Marvisak/VIctory), Marvisak and contributors supplied the original loader, runtime services, D3D12 backend and shader translator.
- Additional contributors and projects are credited in the [upstream credits](docs/upstream-readme.md#credits) and source headers.

The code is GPL-3.0-or-later. See [LICENSE](LICENSE). The inherited BCPack format table exception is documented in the [asset policy](docs/asset-policy.md). Game executables, assets, captured frames and shader dumps belong outside the source repository.
