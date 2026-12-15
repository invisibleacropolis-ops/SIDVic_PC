# Credits

`sidv-c64` is GPL-3.0-or-later. It draws on the following sources.

## Code references

- **zinc64** by Sebastian Jastrzebski, GPL-3.0
  (`crates/engine/src/chip/cpu/{cpu.rs,uops.rs}`, checkout `3c1cb6a`).
  The structure of the CPU core, each opcode as a static program of
  one-bus-access micro-ops, follows zinc64's `uops.rs`.
  The CIA 6526 (`src/cia/`) is ported from zinc64's `crates/engine/src/chip/cia/{cia,timer,cycle_counter,rtc}.rs`
  (same checkout): the timer delay pipelines, the ICR/IRQ delay and the
  unit tests are kept; logging, the pin/port/IRQ-line types and keyboard and
  joystick handling are removed, and the time-of-day clock is completed
  (tenths divider, alarm, read latch). The pipelines follow Wolfgang Lorenz'
  "A Software Model of the CIA6526".
- **RustC64Emulator** by JamesLinYJ, MIT (`src/core/cpu/Cpu6502.ts`,
  checkout `e2e0715`). Reference for cycle-accurate NMOS semantics: dummy
  reads, RMW double writes, and decimal mode. `src/core/cpu/CpuInterruptTiming.ts`,
  `CpuIrqLine.ts` and `CpuNmiLine.ts` (and their tests) were consulted for
  interrupt timing: the second-to-last-cycle poll, the taken-branch delay, NMI
  hijacking of BRK/IRQ, and no poll at the end of an interrupt sequence. The
  implementation here is a per-cycle poll-sample model, not a port.
- **crabsid** by Mikael Lund, MIT (`src/memory.rs`). Reference for the KERNAL
  stub idea: an RTS-filled `$E000-$FFFF` image whose IRQ entry at `$FF48`
  trampolines through the RAM vector at `$0314`. The stub here is assembled
  independently (with the real KERNAL push/dispatch/acknowledge/pop path),
  and unlike crabsid it honours LORAM and CHAREN in the I/O decode.
  The PSID/RSID parser (`src/sid_file.rs`) is ported from crabsid's
  `src/sid_file.rs`: header offsets, Latin-1 strings and the embedded load
  address are kept; the `std::io` errors become a `SidFileError` enum, the
  MD5 and chip-model handling are dropped, and version, bounds, multi-SID
  address and flag validation follow HVSC's `SID_file_format.txt`.
  `psid_iomap` in `src/tune.rs` (the `$01` banking for a PSID's init and play
  addresses) is ported from crabsid's `src/player.rs`, which mirrors
  libsidplayfp's psiddrv `iomap`. The in-RAM driver (`src/driver.rs`) is
  assembled independently.

## Test data

- **SingleStepTests/65x02** (https://github.com/SingleStepTests/65x02,
  commit `2f6980a2d95757486c7bee24355c360e40e2a224`), MIT. The 16 samples per
  opcode in `tests/fixtures/cpu/singlestep_6502_16.json` were copied verbatim
  from RustC64Emulator's `tools/reference/SingleStep6502Samples.json`, which
  extracted them from that repository.
- **6502_65C02_functional_tests** by Klaus Dormann, GPL-3.0
  (https://github.com/Klaus2m5/6502_65C02_functional_tests). The assembled
  `tests/fixtures/cpu/6502_functional_test.bin` (SHA-256
  `fa12bfc761e6f9057e4cc01a665a7b800ff01ae91f598af1e39a1201d01953fd`) was
  downloaded unmodified from `bin_files/6502_functional_test.bin` on the master
  branch. `tests/functional_test.rs` runs it; success is a trap at `$3469`.
