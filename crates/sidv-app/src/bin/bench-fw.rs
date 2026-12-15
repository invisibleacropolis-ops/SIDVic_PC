//! Headless measurement of the actual app callback, OS, cartridges and chip models.
#![recursion_limit = "256"]
use anyhow::{Context, Result, bail, ensure};
use sidv_app::audio::OutputBuffer;
use sidv_app::engine::{Controller, Engine, EngineCommand, Rack};
use sidv_app::midi_io::MidiBytes;
use sidv_c64::VideoStandard;
use sidv_core::{ChipConfig, ChipModel, resource_activity};
use sidv_fw::os::modulation::{MatrixSlot, ModSource};
use sidv_fw::os::patch::{CtrlDest, CtrlSource, LfoShape, Patch, Wave};
use sidv_fw::os::rack::{Binding, Layout, Slot};
use sidv_fw::param::ParamId;
use sidv_fw::tracker::{Note, Row, Switch, WaveCell};
use std::alloc::{GlobalAlloc, Layout as AllocationLayout, System};
use std::cell::Cell;
use std::time::{Duration, Instant};

struct CountedSystem;
thread_local! {
    static TRACK: Cell<bool> = const { Cell::new(false) };
    // Allocations, frees, allocated bytes, freed bytes; calling thread only.
    static COUNTS: Cell<[u64; 4]> = const { Cell::new([0; 4]) };
}
fn count(index: usize, bytes: usize) {
    TRACK.with(|track| {
        if track.get() {
            COUNTS.with(|cell| {
                let mut counts = cell.get();
                counts[index] += 1;
                counts[index + 2] += bytes as u64;
                cell.set(counts);
            });
        }
    });
}
unsafe impl GlobalAlloc for CountedSystem {
    unsafe fn alloc(&self, layout: AllocationLayout) -> *mut u8 {
        count(0, layout.size());
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: AllocationLayout) {
        count(1, layout.size());
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: AllocationLayout, size: usize) -> *mut u8 {
        count(1, layout.size());
        count(0, size);
        unsafe { System.realloc(ptr, layout, size) }
    }
}
#[global_allocator]
static ALLOCATOR: CountedSystem = CountedSystem;

struct Options {
    sids: usize,
    rate: u32,
    frames: usize,
    seconds: f64,
    variant: String,
    edits: bool,
}
impl Options {
    fn parse() -> Result<Option<Self>> {
        let mut result = Self {
            sids: 8,
            rate: 48_000,
            frames: 128,
            seconds: 3.0,
            variant: "6581-ekv".into(),
            edits: false,
        };
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--help" | "-h" => {
                    println!(
                        "bench-fw --sids 1..8 --rate 44100|48000 --frames 64|128|256 --seconds 0.1..30 --variant 6581-ekv|8580|mixed|fantasy-6581|fantasy-8580|fantasy-mixed [--edits]\nReal single-callback-thread app engine; no device or alternative worker renderer. --edits adds live clock, supply modulation and background capacitor preparation."
                    );
                    return Ok(None);
                }
                "--edits" => result.edits = true,
                "--sids" => result.sids = args.next().context("missing SID count")?.parse()?,
                "--rate" => result.rate = args.next().context("missing rate")?.parse()?,
                "--frames" => {
                    result.frames = args.next().context("missing frame count")?.parse()?
                }
                "--seconds" => result.seconds = args.next().context("missing duration")?.parse()?,
                "--variant" => result.variant = args.next().context("missing variant")?,
                _ => bail!(
                    "unknown option {arg}; use --help (old spike worker/control-rate flags are removed)"
                ),
            }
        }
        ensure!((1..=8).contains(&result.sids), "1..8 SIDs required");
        ensure!(
            [44_100, 48_000].contains(&result.rate),
            "rate must be 44100 or 48000"
        );
        ensure!(
            [64, 128, 256].contains(&result.frames),
            "frames must be 64, 128 or 256"
        );
        ensure!(
            result.seconds.is_finite() && (0.1..=30.0).contains(&result.seconds),
            "duration must be 0.1..30 seconds"
        );
        ensure!(
            [
                "6581-ekv",
                "8580",
                "mixed",
                "fantasy-6581",
                "fantasy-8580",
                "fantasy-mixed"
            ]
            .contains(&result.variant.as_str()),
            "unknown physical variant"
        );
        Ok(Some(result))
    }
}

/// Sixty-four real routes, all voices, four busy LFOs/envelopes and three tables.
fn dense_patch(supply: bool) -> Patch {
    let mut p = sidv_app::synth::init_patch();
    p.speed = 200;
    p.filter.env_depth = 32;
    p.filter.lfo_depth = 24;
    for (i, osc) in p.osc.iter_mut().enumerate() {
        osc.wave = [Wave::Pulse, Wave::Saw, Wave::Triangle][i];
        osc.sync = i == 1;
        osc.ring = i == 2;
        osc.vibrato_depth = 8;
        osc.vibrato_lfo = i as u8;
        osc.pwm_depth = 20;
        osc.pwm_add = 1;
        osc.portamento = 8;
        osc.table_speed = 1 + i as u8;
    }
    for (i, lfo) in p.lfo.iter_mut().enumerate() {
        lfo.shape = [
            LfoShape::Triangle,
            LfoShape::Saw,
            LfoShape::Pulse,
            LfoShape::Random,
        ][i];
        lfo.speed = [1, 3, 7, 20][i];
        lfo.depth = 80;
        lfo.add = ((i + 1) % 4) as u8;
        lfo.add_depth = 16;
        lfo.lace = 3;
        lfo.lace_with = ((i + 2) % 4 + 1) as u8;
        lfo.sample_hold = 2;
        lfo.ctrl_source = CtrlSource::Lfo(((i + 3) % 4) as u8);
        lfo.ctrl_dest = CtrlDest::Depth;
        lfo.ctrl_value = 100;
        lfo.fade_in = 4;
    }
    for env in &mut p.env {
        env.depth = 64;
        env.attack = 2;
        env.decay = 8;
        env.sustain = 80;
        env.release = 8;
    }
    for table in &mut p.tables {
        for (n, row) in table.rows.iter_mut().enumerate() {
            *row = Row {
                note: Note::Up((n % 12) as u8),
                wave: WaveCell::Bits([0x40, 0x20, 0x10][n % 3]),
                sync: if n % 2 == 0 { Switch::On } else { Switch::Off },
                ..Row::EMPTY
            };
        }
        table.rows[63] = Row {
            command: sidv_fw::tracker::Command::Jump(0),
            ..Row::EMPTY
        };
    }
    for (k, route) in p.matrix.iter_mut().enumerate() {
        *route = MatrixSlot {
            on: true,
            source: Some(ModSource::Lfo((k % 4) as u8)),
            via: Some(ModSource::Velocity),
            amount: if k % 2 == 0 { 2 } else { -2 },
            bias: 0,
            dest: Some(ParamId([96, 16, 48, 80, 9, 41, 73, 129][k % 8])),
        };
    }
    if supply {
        p.matrix[63].dest = Some(ParamId(292));
        p.matrix[63].amount = 16;
    }
    p.clamp();
    p
}

fn send(controller: &mut Controller, command: EngineCommand, rejected: &mut u64) {
    if controller.push(command).is_err() {
        *rejected += 1;
    }
}
fn settle(engine: &mut Engine, controller: &Controller) -> Result<()> {
    let start = Instant::now();
    while controller.has_pending_preparations() {
        engine.fill_at(&mut [], 0);
        ensure!(
            start.elapsed() < Duration::from_secs(30),
            "preparation did not settle within 30s"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}
fn percentile(sorted: &[f64], q: f64) -> f64 {
    sorted[((sorted.len() as f64 * q).ceil() as usize)
        .saturating_sub(1)
        .min(sorted.len() - 1)]
}

fn main() -> Result<()> {
    let Some(options) = Options::parse()? else {
        return Ok(());
    };
    ensure!(!cfg!(debug_assertions), "run this benchmark with --release");
    let cold = Instant::now();
    let fantasy = options.variant.starts_with("fantasy-");
    let base_variant = options
        .variant
        .strip_prefix("fantasy-")
        .unwrap_or(&options.variant);
    let configs: Vec<_> = (0..options.sids)
        .map(|i| {
            let model = if base_variant == "8580" || (base_variant == "mixed" && i % 2 == 1) {
                ChipModel::Mos8580
            } else {
                ChipModel::Mos6581
            };
            let mut cfg = ChipConfig::new(model);
            if fantasy {
                cfg.circuit = sidv_core::circuit::Circuit::FANTASY;
            }
            cfg.sample_freq = options.rate;
            cfg
        })
        .collect();
    let mut layout = Layout::default();
    for (i, slot) in layout.slots.iter_mut().enumerate() {
        *slot = Slot {
            enabled: i < options.sids,
            channel: i as u8,
            chips: 1 << i,
        };
    }
    let patch = dense_patch(options.edits);
    let patches = vec![patch; options.sids];
    let mut engine = Engine::new(options.rate);
    let mut controller = engine.take_controller().unwrap();
    engine.start_rack(
        Rack::try_new(VideoStandard::Pal, configs.clone())
            .map_err(|e| anyhow::anyhow!("invalid benchmark rack: {e:?}"))?
            .with_os(&patches, layout),
    );
    let telemetry = engine.telemetry();
    let (mut midi, rx) = sidv_app::midi_io::midi_channel(4096);
    let mut rejected = 0;
    send(
        &mut controller,
        EngineCommand::AttachInput {
            input: 0,
            rx: Box::new(rx),
        },
        &mut rejected,
    );
    send(
        &mut controller,
        EngineCommand::SetUnlimited { input: 0, on: true },
        &mut rejected,
    );
    let bindings = (0..options.sids)
        .map(|c| Binding {
            input: 0,
            channel: c as u8,
            source: sidv_fw::midi::Source::Cc(1),
            slot: c as u8,
            param: ParamId(96),
        })
        .collect();
    send(
        &mut controller,
        EngineCommand::SetBindings(Box::new(bindings)),
        &mut rejected,
    );
    if options.edits {
        for (c, cfg) in configs.iter().enumerate() {
            send(
                &mut controller,
                EngineCommand::PrepareSupply {
                    chip: c as u8,
                    config: Box::new(*cfg),
                },
                &mut rejected,
            );
        }
    }
    settle(&mut engine, &controller)?;
    let mut adapter = OutputBuffer::default();
    let mut output = vec![0.0f32; options.frames * 2];
    let callbacks =
        (options.seconds * f64::from(options.rate) / options.frames as f64).ceil() as usize;
    let mut times = vec![0.0f64; callbacks];
    let cold_ms = cold.elapsed().as_secs_f64() * 1e3;
    let initial_preparation = controller.statistics();
    let mut last_applied = std::array::from_fn::<_, 8, _>(|c| controller.progress(c).applied);
    let mut applied_during_render = 0u64;
    let mut midi_sent = 0u64;
    let mut midi_rejected = 0u64;
    let mut nonzero = 0u64;
    let mut hash = 0xcbf29ce484222325u64;
    let mut next_traffic = 0u64;
    let mut next_note = 0u64;
    let mut next_edit = 0u64;
    let mut note = 48u8;
    let mut round = 0u64;
    let mut edits_requested = 0u64;
    let mut clock_commands = 0u64;
    let mut supply_min = [f64::INFINITY; 8];
    let mut supply_max = [f64::NEG_INFINITY; 8];
    let before_resources = resource_activity();
    COUNTS.with(|c| c.set([0; 4]));
    let wall = Instant::now();
    for (i, elapsed) in times.iter_mut().enumerate() {
        let at_us = (i as u64 * options.frames as u64 * 1_000_000) / u64::from(options.rate);
        if at_us >= next_traffic {
            for c in 0..options.sids {
                let mut packet = |data| {
                    let msg = MidiBytes {
                        input: 0,
                        at_us,
                        len: 3,
                        data,
                        event: None,
                    };
                    if midi.push(msg).is_ok() {
                        midi_sent += 1;
                    } else {
                        midi_rejected += 1;
                    }
                };
                packet([0xb0 | c as u8, 1, (round % 128) as u8]);
                packet([0xe0 | c as u8, (round % 128) as u8, 64]);
                packet([0xb0 | c as u8, 64, if round % 10 < 5 { 127 } else { 0 }]);
                if at_us >= next_note {
                    packet([0x80 | c as u8, note, 0]);
                    packet([0x90 | c as u8, 48 + ((round / 5) % 24) as u8, 100]);
                }
            }
            if at_us >= next_note {
                note = 48 + ((round / 5) % 24) as u8;
                next_note += 100_000;
            }
            if options.edits {
                for c in 0..options.sids {
                    let bend = 1.0 + 0.05 * (round as f64 * 0.37).sin();
                    send(
                        &mut controller,
                        EngineCommand::SetClock { sid: c as u8, bend },
                        &mut rejected,
                    );
                    clock_commands += 1;
                }
            }
            next_traffic += 20_000;
            round += 1;
        }
        if options.edits && at_us >= next_edit {
            let chip = edits_requested as usize % options.sids;
            let mut cfg = configs[chip];
            let scale = if edits_requested.is_multiple_of(2) {
                1.01
            } else {
                0.99
            };
            cfg.circuit.mos6581.cap *= scale;
            cfg.circuit.mos6581.cap2 *= scale;
            cfg.circuit.mos8580.cap *= scale;
            cfg.circuit.mos8580.cap2 *= scale;
            send(
                &mut controller,
                EngineCommand::Configure {
                    sid: chip as u8,
                    config: Box::new(cfg),
                },
                &mut rejected,
            );
            edits_requested += 1;
            next_edit += 250_000;
        }
        TRACK.with(|t| t.set(true));
        let start = Instant::now();
        adapter.render(&mut output, 2, &mut |mono| engine.fill_at(mono, at_us));
        *elapsed = start.elapsed().as_secs_f64() * 1e6;
        TRACK.with(|t| t.set(false));
        for value in &output {
            ensure!(value.is_finite(), "nonfinite callback audio");
            nonzero += u64::from(*value != 0.0);
            hash = (hash ^ u64::from(value.to_bits())).wrapping_mul(0x100000001b3);
        }
        // The real UI consumes changes outside audio. No snapshot clone/allocation.
        let mut snapshot = telemetry.lock().unwrap();
        for (c, previous) in last_applied.iter_mut().enumerate().take(options.sids) {
            let applied = snapshot.configuration[c].applied;
            if applied != *previous {
                applied_during_render += 1;
                *previous = applied;
            }
        }
        for (c, probe) in snapshot.probes.iter().enumerate() {
            if let Some(volts) = probe.supply.applied_volts {
                supply_min[c] = supply_min[c].min(volts);
                supply_max[c] = supply_max[c].max(volts);
            }
        }
        snapshot.changes.clear();
    }
    let wall_seconds = wall.elapsed().as_secs_f64();
    let after_resources = resource_activity();
    let counts = COUNTS.with(Cell::get);
    let snapshot = telemetry.lock().unwrap();
    let storage = snapshot.storage;
    let input_bytes = snapshot.input_activity[0];
    let rendered_samples = snapshot.elapsed_samples;
    let configured_chips = snapshot.probes.len();
    let active_matrix_slots = snapshot
        .effective
        .iter()
        .map(|p| p.matrix.iter().filter(|r| r.active()).count())
        .sum::<usize>();
    drop(snapshot);
    let first_callback_us = times[0];
    let mut steady = times[1..].to_vec();
    steady.sort_unstable_by(f64::total_cmp);
    times.sort_unstable_by(f64::total_cmp);
    let deadline_us = options.frames as f64 * 1e6 / f64::from(options.rate);
    let over_budget = times.iter().filter(|&&t| t > deadline_us).count();
    let preparation_pending_at_end = controller.has_pending_preparations();
    let builds_during_render = controller.statistics().built - initial_preparation.built;
    let settle_start = Instant::now();
    settle(&mut engine, &controller)?;
    let post_run_settle_ms = settle_start.elapsed().as_secs_f64() * 1e3;
    let final_preparation = controller.statistics();
    let resources = serde_json::json!({ "cache_accesses": after_resources.cache_accesses-before_resources.cache_accesses, "builds": after_resources.builds-before_resources.builds, "warm_cycles": after_resources.warm_cycles-before_resources.warm_cycles });
    ensure!(
        counts == [0; 4] && before_resources == after_resources,
        "callback resource contract failed: {counts:?}, {resources}"
    );
    ensure!(
        nonzero > 0 && configured_chips == options.sids && active_matrix_slots == options.sids * 64,
        "production workload did not run"
    );
    ensure!(
        rendered_samples == (callbacks * options.frames) as u64,
        "output accounting mismatch"
    );
    ensure!(
        rejected == 0 && midi_rejected == 0 && adapter.rejected_callbacks == 0,
        "queue/device admission failure"
    );
    ensure!(
        input_bytes == midi_sent as u32 * 3,
        "MIDI packets were not consumed"
    );
    let supply_ranges: Vec<_> = (0..options.sids)
        .map(|c| [supply_min[c], supply_max[c]])
        .collect();
    let memory = process_memory();
    println!(
        "{}",
        serde_json::json!({
            "path": "OutputBuffer::render -> Engine::fill_at -> Rack::run -> sidv_fw::os::rack::Os -> Machine/Sid", "profile": "release", "video": "PAL", "callback_threads": 1, "device_opened": false, "hardware_underruns": null,
            "sids": options.sids, "variant": options.variant, "rate": options.rate, "frames": options.frames, "channels": 2, "edits": options.edits, "active_matrix_slots": active_matrix_slots,
            "callbacks": callbacks, "audio_seconds": rendered_samples as f64 / f64::from(options.rate), "wall_seconds": wall_seconds, "realtime_factor": rendered_samples as f64 / f64::from(options.rate) / wall_seconds,
            "cold_prepare_ms": cold_ms, "first_callback_us": first_callback_us, "deadline_us": deadline_us,
            "p50_us": percentile(&times, 0.50), "p99_us": percentile(&times, 0.99), "p999_us": percentile(&times, 0.999), "max_us": times[times.len()-1], "steady_max_us": steady[steady.len()-1], "callback_work_seconds": times.iter().sum::<f64>() / 1e6, "budget_exceedances": over_budget,
            "target_met_in_observed_window": percentile(&times, 0.999) < deadline_us * 0.5 && times[times.len()-1] < deadline_us * 0.8,
            "callback_allocations": counts[0], "callback_frees": counts[1], "callback_allocated_bytes": counts[2], "callback_freed_bytes": counts[3], "callback_resources": resources,
            "command_rejections": rejected, "midi_packets": midi_sent, "midi_rejections": midi_rejected, "input_bytes": input_bytes, "storage": { "midi_backpressure": storage.midi_backpressure, "telemetry_overflow": storage.telemetry_overflow, "resource_deferrals": storage.resource_deferrals, "large_callbacks": storage.large_callbacks }, "device_rejections": adapter.rejected_callbacks,
            "cold_worker_builds": initial_preparation.built, "worker_builds": final_preparation.built, "worker_coalesced": final_preparation.coalesced, "worker_stale": final_preparation.stale, "worker_retired": final_preparation.retired, "worker_reclaimed": final_preparation.reclaimed,
            "config_edits_requested": edits_requested, "clock_commands": clock_commands, "supply_applied_ranges": supply_ranges, "preparation_pending_at_end": preparation_pending_at_end, "post_run_settle_ms": post_run_settle_ms,
        "worker_builds_during_render": builds_during_render, "applied_config_swaps_during_render": applied_during_render,
            "nonzero_channel_samples": nonzero, "pcm_f32_hash": format!("{hash:016x}"), "process_memory": memory,
            "timing_source": "std::time::Instant, unpaced headless calls including allocator instrumentation and stereo conversion; event submission/UI consumption outside timed callback", "observation_limit": "short software window; no device scheduling, CPU isolation, GUI contention or hardware underrun certification"
        })
    );
    Ok(())
}

fn process_memory() -> serde_json::Value {
    // Windows host observation, outside preparation/callback timers.
    let script = format!(
        "$p=Get-Process -Id {}; @{{working_set_bytes=$p.WorkingSet64; peak_working_set_bytes=$p.PeakWorkingSet64}} | ConvertTo-Json -Compress",
        std::process::id()
    );
    std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-Command", &script])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| serde_json::from_slice(&o.stdout).ok())
        .unwrap_or(serde_json::Value::Null)
}
