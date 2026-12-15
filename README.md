# SIDVicious (PC)

A circuit-level **MOS 6581 / 8580 SID synthesizer** and **cycle-accurate Commodore 64 playback engine** written in Rust (Edition 2024).

SIDVicious models every stage of the SID audio path from physical circuit equations—oscillator waveform buses, ADSR envelope logic, R-2R multiplying DACs, nonlinear MOS state-variable filters, active resonance & EXT feedback networks, analog supply rails, board output stages, and an active virtual-earth stereo summing console—while supporting both **Vintage** (1982/1987 hardware-accurate) and **Fantasy Clean** (modern studio-grade, defect-free circuit topologies) modes per chip slot.

![SIDVicious 16-bit Pixel-Art Synth Console](docs/screenshot_synth.png)

---

## Highlights

- **Up to 8 Independent SID Chips (`MAX_SIDS = 8`)**: Mix 6581 and 8580 models freely across an 8-chip stereo rack, with deterministic parallel chip execution and zero audio-callback heap allocations.
- **Dual Circuit Philosophy — Vintage & Fantasy Clean**:
  - **Vintage**: Preserves original MOS 6581 / 8580 hardware characteristics (ADSR LFSR delay bug, floating waveform bus decay, non-monotonic 6581 R-2R ladders, CAP1 spline op-amp curves, piecewise-linear or full Ebers-Moll C64 output follower + RF modulator) for faithful `.sid` playback.
  - **Fantasy Clean**: Modern-spec physical circuit designs solved with exact KCL/ODE math—zero-defect threshold-comparator ADSR, zero-drift CMOS waveform latches, DC-balanced multiplying DACs, monotonic 11-bit cutoff R-2R ladder, continuous analytic supply-aware MOS op-amps with exact per-branch nonlinear KCL, push-pull wideband studio output buffer, and regulated or shared RC supply rails.
- **Continuous Instant Live `Vdd` Modulation**: In `OpAmpMode::Fantasy`, analog supply voltage modulates continuously in O(1) time with exact charge conservation (`Q = C * Vc`), requiring no prebuilt `VddSteps` table banks.
- **Active Stereo Console**: Per-chip constant-power panning (normalized `(1.0, 1.0)` at center), per-channel trim gain, and ±15 V virtual-earth studio summing feeding dual L/R fixed-time reconstruction FIRs and native stereo `cpal` output.
- **High-Rate Circuit Modulation (`>= 2 kHz`)**: C0-continuous sub-tick LFO evaluation for chip-level analog parameters (`Clock`, `Voltage`, `Filter Range`, `Feedback`, `Res Boost`, `Bit Crush`), eliminating 50–200 Hz control-rate zipper noise.
- **Complete Versioned Runtime Snapshots**: `RuntimeSnapshot` (`RUNTIME_SNAPSHOT_VERSION = 1`) captures all digital registers/pipeline latches plus every analog capacitor voltage (filter integrators, resonance drive, pre-/post-board feedback, board `C37`/`C13`/`C18`) and live supply/range/clock state for sub-nanovolt exact replay.
- **Embedded-Ready Core**: `sidv-core`, `sidv-c64`, `sidv-control`, and `sidv-fw` all compile cleanly as `#![no_std]` crates (`sidv-fw` is zero-allocation).

---

## Signal Path & Circuit Architecture

```text
MIDI / Tracker / C64 6510 Bus
          │
          ▼
┌─────────────────────────────────────────────────────────────────────────┐
│ 1. Digital Front-End (3 voices/chip, sidv-core::{wave, envelope})       │
│    • 24-bit phase accumulators, hard sync, ring mod, 23-bit noise LFSR  │
│    • AdsrMode: Vintage (1982 LFSR quirks) | Fantasy (clean comparator)  │
│    • BusLeakage: VintageCycles | PhysicalTime (RC) | ZeroDrift (CMOS)   │
└──────────────────────────────────┬──────────────────────────────────────┘
                                   ▼
┌─────────────────────────────────────────────────────────────────────────┐
│ 2. Multiplying DACs (sidv-core::{dac, voice, live})                     │
│    • 12-bit wave & 8-bit env R-2R ladders + configurable 6581 cutoff    │
│    • dac_balanced: centers 6581 wave zero (0x800), removes env DC thump │
│    • DacBank::interpolated: smooth zipper-free live Bit Crush           │
└──────────────────────────────────┬──────────────────────────────────────┘
                                   ▼
┌─────────────────────────────────────────────────────────────────────────┐
│ 3. Physical Analog Filter & Feedback (sidv-core::{filter_ekv, feedback})│
│    • OpAmpMode::Vintage: CAP1 spline tables + stepped VddSteps          │
│    • OpAmpMode::Fantasy: analytic MOS op-amps, exact per-branch KCL,    │
│      L1 Hermite VCR current table, instant charge-conserving live Vdd   │
│    • Coupled LM13700 differential-pair resonance drive & EXT feedback   │
│    • Integrating-factor RK4 (CoupledLinear) / RK2 solvers               │
└──────────────────────────────────┬──────────────────────────────────────┘
                                   ▼
┌─────────────────────────────────────────────────────────────────────────┐
│ 4. Supply Rail & Board Output Stage (sidv-core::{supply_network,        │
│    external_filter}, sidv-c64::machine)                                 │
│    • SupplyMode: Regulated (zero droop) | SharedRail (coupled RC sag)   │
│    • BoardTopology:                                                     │
│        - VintageLinear: piecewise-linear 2SC1815 follower + RF load     │
│        - FantasyStudio: 50 Ω die driver + push-pull buffer (>40 kHz)    │
│        - FullC64: 1 kΩ die driver + smooth Ebers-Moll BJT + C18/Q5 RF   │
│    • FeedbackTap: PreBoard (die out) | PostBoardJack (loaded jack RC)   │
└──────────────────────────────────┬──────────────────────────────────────┘
                                   ▼
┌─────────────────────────────────────────────────────────────────────────┐
│ 5. Active Stereo Console & Fixed-Time FIR (sidv-core::{console,         │
│    sampler::fixed}, sidv-c64::machine)                                  │
│    • Per-chip ChannelStrip (pan, gain) -> ±15 V virtual-earth L/R bus   │
│    • Shared dual L/R fixed-time reconstruction FIR (dual-f64x4 SIMD)    │
│    • Lock-free stereo cpal output (zero callback allocations)           │
└─────────────────────────────────────────────────────────────────────────┘
```

---

## Workspace Structure

```text
SIDVic_PC/
├── Cargo.toml                  # Workspace manifest (Rust 2024, thin LTO release)
├── Cargo.lock                  # Locked dependency versions
├── LICENSE                     # GNU General Public License v3.0 or later
├── rust-toolchain.toml         # Pinned Rust 1.93.1 toolchain
├── README.md                   # This document
├── docs/                       # Application screenshots & documentation assets
├── crates/
│   ├── sidv-core/              # Physical MOS 6581/8580 SID DSP, Fantasy circuits, board, console (no_std)
│   ├── sidv-c64/               # Cycle-stepped 6510 CPU, VIC-II, CIAs, PSID/RSID loader, 8-SID Machine (no_std)
│   ├── sidv-control/           # Polyphonic voice allocator, SID register panel & command queue (no_std)
│   ├── sidv-fw/                # Instrument OS: patches, 64-slot mod matrix, LFOs/envs/tables, MIDI/NRPN, SVP (no_std)
│   ├── sidv-app/               # Standalone desktop synthesizer & SID player GUI (`sidvicious`, `bench-fw`)
│   └── sidv-cli/               # Headless CLI tool: render, trace, measure, compare, benchmark (`sidv`)
└── tests/
    ├── scripts/                # .sidw deterministic register scripts
    ├── tunes/synthetic/        # Synthetic PSID/RSID test tunes
    ├── golden/                 # Reference WAV renders & tune register write logs
    └── fixtures/               # Pure data fixtures for physical supply KCL & waveform trace tests
        ├── supply/             # Independent KCL / trajectory verification CSVs
        └── waveform/           # Pinned waveform traces & VICE noise-writeback test binaries
```

### Crate Breakdown

| Crate | `no_std` | Role |
|---|---|---|
| `sidv-core` | Yes (`alloc` + `libm`) | Core SID emulation: oscillators, ADSR, R-2R DACs, 6581 EKV & 8580 CMOS filters, analytic `FantasyOpAmp`, LM13700 resonance drive, EXT feedback, `ExternalFilter` board topologies, `SupplyNetwork`, `StereoConsole`, `FixedReconstruction` FIR, and `RuntimeSnapshot`. |
| `sidv-c64` | Yes (`alloc`) | Cycle-accurate C64 machine (6510 CPU, VIC-II raster/badlines, dual 6526 CIAs, memory map, PSID/RSID loader) and multi-SID `Machine` with shared pre-FIR summing, unwind-safe `ChipPool`, dual-domain shared PSU rails, and stereo rendering. |
| `sidv-control` | Yes (`alloc`) | High-level polyphonic voice allocation, normalized parameter-to-SID-register panel mapping, and lock-free command definitions. |
| `sidv-fw` | Yes (zero alloc) | Deterministic synthesizer firmware OS driving up to 8 chips: 64-slot modulation matrix, 4 LFOs (with sub-tick continuous evaluation), 4 envelopes, tracker tables, tempo/transport sync, MIDI CC/NRPN/14-bit parser, and `.svp` binary patch serialization. |
| `sidv-app` | `std` (desktop) | `egui`/`eframe` desktop application (`sidvicious`), true stereo `cpal` audio engine, lock-free command/telemetry rings, off-thread `PreparedConfig` handover worker, MIDI I/O (including Windows MIDI Services virtual port), patch library & chip setup UI, and `bench-fw` benchmark binary. |
| `sidv-cli` | `std` (CLI) | Headless tool (`sidv`) for rendering `.sid` tunes and `.sidw` register scripts to WAV, exporting cycle-level state CSV traces, measuring levels/spectra, comparing WAVs, and running CPU/chip benchmarks. |

---

## Getting Started

### Prerequisites

- **Rust 1.93.1** (automatically selected via `rust-toolchain.toml`).
- On Windows, the MSVC C++ build tools (`x86_64-pc-windows-msvc`).

### Build All Binaries (Release)

```powershell
cargo build --locked --release --workspace
```

This builds three executables in `target/release/`:
1. `sidvicious.exe` — Standalone desktop synthesizer & SID player GUI.
2. `sidv.exe` — Headless CLI renderer, tracer, and analyzer.
3. `bench-fw.exe` — Headless realtime callback benchmark & allocation auditor.

### Run the Desktop Synthesizer

```powershell
cargo run --locked --release -p sidv-app --bin sidvicious
```

You can optionally pass `.sid` files or folders on the command line to populate the playlist on startup:

```powershell
.\target\release\sidvicious.exe path\to\tunes\
```

#### Desktop App Highlights
- **16-Bit Pixel-Art Hardware Console (1080p Native)**: Crisp nearest-neighbor bitmap typography (`5×7` / `4×5` pixel fonts), 1 px pixel bevels, metallic hatched panels, and exact `2×` integer scaling (`1×` / `2×` / `AUTO`) designed to fit completely on a 1920×1080 screen with zero scrolling on the main synth console.
- **Variable `[LOOK]` Color Engine**: Switch between built-in palettes (**RECON**, **C64**, **AMBER**) or sculpt your own console theme in real time with 7 continuous color-scheme sliders (`Primary Hue`, `Chassis Hue`, `CRT Hue`, `Accent Hue`, `Saturation`, `Panel Lift`, `Phosphor`), persisted automatically in `%APPDATA%\SIDVicious\look.json`.
  <details>
  <summary>Preview: C64 Palette &amp; [LOOK] Color Sliders</summary>

  ![SIDVicious C64 Palette and LOOK Sliders](docs/screenshot_look.png)
  </details>
- **Synth Console**: 3-voice oscillator strip with DIP-28 `MOS 6581/8580` status graphic, vertical pixel ADSR faders, interactive Filter XY CRT (`Cutoff` / `Resonance` drag pad + `LP`/`BP`/`HP` filter modes), 4 LFOs, 4 assignable Envelopes, front-page 64-slot Modulation Matrix, playable 2-octave pixel keybed (with QWERTY keyboard input and `[OCT-]`/`[OCT+]`/`[VEL]`/`[HOLD]`/`[MONO]`), and a bottom hardware telemetry deck (7-segment BPM/voice LCD, dual-channel L/R pixel oscilloscope, and green phosphor diagnostic log).
- **Consolidated Top-Bar Popovers**: Quick access to `[MIDI/IO]` (audio/MIDI device & buffer routing), `[RACK]` (1–8 SID slots, polyphony & voice allocation), `[LIBRARY]` (`.svp` patch browser), `[LOOK]` (live theme sliders & scale), and `[?]` (shortcut guide).
- **Chip Lab**: Dedicated per-slot hardware bench with a one-click **"Fantasy Clean"** preset (`AdsrMode::Fantasy`, `BusLeakage::ZeroDrift`, `dac_balanced`, monotonic 6581 cutoff DAC, `OpAmpMode::Fantasy`, and `Board::FANTASY_STUDIO`), plus granular circuit controls for ADSR mode, bus leakage, DACs, op-amp mode, board topology (`Vintage Linear` / `Fantasy Studio` / `Full C64`), feedback tap, stereo pan, and gain. All 87 chip/circuit parameters persist in `.svp` patch files.
- **Tables, Player & Debug**: Dedicated pages for tracker-style wave/arpeggio/filter step tables with tempo/transport sync, PSID/RSID `.sid` file playback, and a live 29-register hex inspector, probe monitor, and watchdog log.

---

## Headless CLI (`sidv`)

```powershell
# Render a PSID/RSID tune to WAV (and optionally export SID register writes)
.\target\release\sidv.exe render song.sid -o out.wav --seconds 60 --rate 48000

# Inspect a SID file header as JSON
.\target\release\sidv.exe tune-info song.sid

# Render a deterministic register script (.sidw)
.\target\release\sidv.exe render-script tests\scripts\filter_lp_sweep_res15.sidw -o sweep.wav --variant 6581-ekv

# Trace internal chip state to CSV every 20 cycles
.\target\release\sidv.exe trace tests\scripts\wave_saw.sidw -o saw.csv --every 20

# Measure RMS, peak, DC offset, and spectral peaks of a WAV file
.\target\release\sidv.exe measure sweep.wav

# Compare two WAV files bit-for-bit
.\target\release\sidv.exe compare a.wav b.wav

# Verify or refresh golden WAV renders and synthetic tune write logs
.\target\release\sidv.exe golden
.\target\release\sidv.exe golden-tunes
```

---

## Testing, Linting & Verification

### Run Full Workspace Test Suite (Release)

```powershell
cargo test --locked --release --workspace
```

### Strict Lint & Embedded `no_std` Verification

```powershell
# Zero-warning Clippy across all crates, tests, examples, and binaries
cargo clippy --locked --workspace --all-targets -- -D warnings

# Verify embedded no_std builds
cargo build --locked -p sidv-core --no-default-features --features alloc,libm,ekv-filter
cargo build --locked -p sidv-c64 --no-default-features
cargo build --locked -p sidv-fw --no-default-features
```

### Realtime Callback Benchmark (`bench-fw`)

`bench-fw` executes the exact production audio callback path (`OutputBuffer::render -> Engine::fill_at -> Rack::run -> sidv_fw::os::rack::Os -> Machine/Sid`) under an instrumented global allocator that verifies **zero heap allocations, zero frees, zero table builds, and zero cache lookups** during audio rendering.

```powershell
# 1x Vintage 6581 EKV (128 frames @ 48 kHz)
.\target\release\bench-fw.exe --sids 1 --frames 128 --rate 48000 --variant 6581-ekv

# 8x Vintage 6581 EKV (128 frames @ 48 kHz)
.\target\release\bench-fw.exe --sids 8 --frames 128 --rate 48000 --variant 6581-ekv

# 1x Fantasy Clean 6581 (analytic op-amps + per-branch KCL + studio board)
.\target\release\bench-fw.exe --sids 1 --frames 128 --rate 48000 --variant fantasy-6581

# 8x Fantasy Mixed (4x 6581 + 4x 8580)
.\target\release\bench-fw.exe --sids 8 --frames 128 --rate 48000 --variant fantasy-mixed

# 8x Fantasy Mixed with live 2x clock sweeps, continuous Vdd modulation & background cap swaps
.\target\release\bench-fw.exe --sids 8 --frames 128 --rate 48000 --variant fantasy-mixed --edits
```

#### Reference Headroom (Windows x86_64 Release, 48 kHz, 3.0 s audio)

| Workload | Buffer Deadline | p50 | p99 | Realtime Factor | Peak RAM | Callback Allocs |
|---|---:|---:|---:|---:|---:|---:|
| 1× `6581-ekv` (128 f) | 2,667 µs | 678 µs | 835 µs | 3.91× | 20.1 MB | 0 |
| 8× `6581-ekv` (128 f) | 2,667 µs | 953 µs | 1,537 µs | 2.69× | 20.4 MB | 0 |
| 8× `6581-ekv` (64 f) | 1,333 µs | 483 µs | 872 µs | 2.62× | 20.4 MB | 0 |
| 1× `fantasy-6581` (128 f) | 2,667 µs | 940 µs | 1,097 µs | 2.87× | 22.9 MB | 0 |
| 8× `fantasy-mixed` (128 f) | 2,667 µs | 1,333 µs | 2,079 µs | 1.93× | 28.5 MB | 0 |
| 8× `fantasy-mixed --edits` (128 f) | 2,667 µs | 2,621 µs | 4,372 µs | 0.99× | 31.2 MB | 0 |

---

## MIDI & Control Reference

Print the complete, always-up-to-date MIDI CC & NRPN parameter chart directly from the `sidv-fw` parameter registry:

```powershell
cargo run --locked -p sidv-fw --example midi_chart
```

- **MIDI Input**: Supports standard hardware/virtual MIDI ports via `midir` plus native Windows MIDI Services virtual loopback port (`SIDVicious`).
- **Controllers**: 7-bit CC, 14-bit CC pairs, 14-bit NRPN, pitch bend, channel aftertouch, sustain pedal, MIDI clock/transport sync, and full 64-slot modulation matrix routing (including direct chip-level analog destinations at `>= 2 kHz` continuous sub-tick rate).

---

## License

Licensed under the **GNU General Public License v3.0 or later** (`GPL-3.0-or-later`). See [LICENSE](LICENSE), [crates/sidv-core/LICENSE](crates/sidv-core/LICENSE), and [crates/sidv-c64/CREDITS.md](crates/sidv-c64/CREDITS.md) for license details, upstream credits, and fixture attributions.
