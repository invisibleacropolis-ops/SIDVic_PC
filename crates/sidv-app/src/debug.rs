//! Read-only debug page: every internal value of the selected chip, live, from the
//! chip's own probe (oscillators, envelopes, DAC outputs, filter nodes, output stage).

use eframe::egui;
use sidv_core::{ChipConfig, EnvState, Probe};

/// A labelled column formatter for the voice table.
type Row = (&'static str, fn(&sidv_core::VoiceProbe) -> String);

fn env(s: EnvState) -> &'static str {
    match s {
        EnvState::Attack => "attack",
        EnvState::DecaySustain => "decay/sustain",
        EnvState::Release => "release",
    }
}

/// Draw the probe of chip `sid` (or a note when nothing is playing).
pub fn page(ui: &mut egui::Ui, sid: &mut usize, chips: usize, probe: Option<Probe>, config: Option<ChipConfig>, shadow: Option<&[u8; 25]>, lane: Option<sidv_c64::LaneStatus>) {
    ui.horizontal(|ui| {
        ui.label("Chip:");
        for i in 0..chips.max(1) {
            ui.selectable_value(sid, i, format!("SID {}", i + 1));
        }
    });
    let Some(p) = probe else {
        ui.label("Nothing is playing. Play a tune or start the live rack.");
        return;
    };
    if let Some(c) = config {
        ui.label(format!("{:?} · filter {:?} · curve {:.2} · {} Hz clock · {} Hz out · cycle {}", c.model, c.filter_model, c.filter_curve, c.clock_freq, c.sample_freq, p.cycle));
    }
    ui.label(format!("Supply: requested {:.3} V · applied {} · {:?} · {}",
        p.supply.requested_volts,
        p.supply.applied_volts.map_or("—".to_string(), |v| format!("{v:.3} V")),
        p.supply.status, if p.supply.prepared { "tables ready" } else { "no compatible bank" }));
    ui.weak(p.supply.evidence.label());
    ui.label(format!("Solver range: requested {:.3} oct · applied {:.3} oct · {:?} · {:.3} M steps/s requested / {:.3} M limit",
        p.solver.requested_range_octaves, p.solver.applied_range_octaves, p.solver.status,
        p.solver.requested_substeps_per_second / 1e6, p.solver.live_limit_substeps_per_second / 1e6));
    ui.separator();
    if let Some(lane) = lane {
        ui.label(format!("Native lane: {} requested · {} committed · {}/{} queued · {} rejected · {} waits",
            lane.requested, lane.committed, lane.pending, sidv_c64::LANE_CAPACITY, lane.rejected, lane.backpressure));
        if let Some(commit) = lane.last_commit {
            ui.label(format!("Last latch: master {} + {}/2^32 · SID cycle {} · ${:02X} = ${:02X}",
                commit.at.cycle, commit.at.fraction, commit.chip_cycle, commit.write.reg, commit.write.value));
        }
        ui.collapsing("Native requested / committed registers", |ui| {
            ui.monospace(format!("request {}", lane.requested_regs[..25].iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")));
            ui.monospace(format!("latched {}", lane.committed_regs[..25].iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")));
        });
        ui.separator();
    }
    egui::Grid::new("voices").striped(true).num_columns(4).show(ui, |ui| {
        ui.strong("");
        for v in 1..=3 {
            ui.strong(format!("Voice {v}"));
        }
        ui.end_row();
        let rows: [Row; 12] = [
            ("freq", |v| format!("${:04X}", v.freq)),
            ("pulse width", |v| format!("${:03X}", v.pw)),
            ("control", |v| format!("${:02X}", v.control)),
            ("accumulator", |v| format!("${:06X}", v.acc)),
            ("noise LFSR", |v| format!("${:06X}", v.shift)),
            ("waveform out", |v| format!("${:03X}", v.waveform_out)),
            ("envelope", |v| format!("{:3}  {}", v.env_counter, env(v.env_state))),
            ("rate counter", |v| format!("{} / {}", v.rate_counter, v.rate_period)),
            ("exp counter", |v| format!("{} / {}", v.exp_counter, v.exp_period)),
            ("hold zero", |v| format!("{}", v.hold_zero)),
            ("DAC output", |v| format!("{}", v.output)),
            ("wave/env DAC fractions", |v| format!("{:.6} / {:.6}",v.waveform_dac_fraction,v.envelope_dac_fraction)),
        ];
        for (name, f) in &rows {
            ui.label(*name);
            for v in &p.voices {
                ui.monospace(f(v));
            }
            ui.end_row();
        }
    });
    ui.separator();
    let f = &p.filter;
    egui::Grid::new("filter").striped(true).num_columns(2).show(ui, |ui| {
        for (k, v) in [
            ("cutoff register", format!("${:03X} ({})", f.fc, f.fc)),
            ("cutoff control", format!("{}", f.cutoff_dac)),
            ("resonance", format!("{}", f.res)),
            ("routing (ext v3 v2 v1)", format!("{:04b}", f.filt)),
            ("mode (3off HP BP LP)", format!("{:04b}", f.mode)),
            ("volume", format!("{}", f.vol)),
            ("HP / BP / LP nodes", format!("{} / {} / {}", f.vhp, f.vbp, f.vlp)),
            ("unfiltered mix", format!("{}", f.vnf)),
            ("filter + volume out", format!("{}", f.output)),
            ("board base / coupling", format!("{:.6} / {:.6} V", p.ext.base_volts, p.ext.coupling_volts)),
            ("board jack", format!("{:.6} V", p.ext.output_volts)),
            ("output stage out", format!("{}", p.ext.output)),
            ("sample", format!("{}", p.sample)),
        ] {
            ui.label(k);
            ui.monospace(v);
            ui.end_row();
        }
    });
        ui.label(format!("Unquantized jack {:.6} V · reconstructed peak {:.6} V · above host range {} · PCM clipped {} · nonfinite {}",
            p.sample_volts,p.output_diagnostics.peak_abs_volts,p.output_diagnostics.above_host_range,p.output_diagnostics.pcm_clipped,p.output_diagnostics.nonfinite));
        if let Some(q)=p.physical_filter {
            ui.label(format!("HP/BP/LP {:.6?} V · caps {:.6?} V · charge {:?} C",q.nodes_volts,q.capacitor_volts,q.charge_coulombs));
            ui.label(format!("Last step {:.3e} s · current {:?} A · constraint residual {:?} V · table limits {}",q.step_seconds,q.last_step_current_amps,q.opamp_constraint_residual_volts,q.numerical_domain_limits));
            ui.label(format!("Requested caps {:?} F · applied {:?} F · volume curve endpoint {}",q.requested_capacitance_farads,q.applied_capacitance_farads,q.volume_curve_endpoint));
        }
    if let Some(regs) = shadow {
        ui.separator();
        ui.label("Registers written by the panel ($D400-$D418):");
        ui.monospace(regs.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" "));
    }
}
