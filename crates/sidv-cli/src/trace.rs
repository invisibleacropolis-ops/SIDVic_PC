//! Cycle-stamped CSV traces of internal chip state.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::Context;
use sidv_core::{EnvState, Probe};

use crate::render::build_sid;
use crate::script::Script;

/// CSV header of a trace file.
pub const HEADER: &str = "cycle,\
v1_acc,v1_shift,v1_wave,v1_env,v1_env_state,v1_rate_counter,v1_out,\
v2_acc,v2_shift,v2_wave,v2_env,v2_env_state,v2_rate_counter,v2_out,\
v3_acc,v3_shift,v3_wave,v3_env,v3_env_state,v3_rate_counter,v3_out,\
f_hp,f_bp,f_lp,f_nf,f_out,ext_out,sample,board_enabled,board_base_v,board_coupling_v,board_jack_v,supply_requested_v,supply_applied_v,supply_prepared,supply_status,solver_requested_oct,solver_applied_oct,solver_requested_steps_per_s,solver_status,supply_evidence";

/// `out/t.csv` → `out/t.writes.csv`.
pub fn writes_path(trace: &Path) -> PathBuf {
    let stem = trace
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    trace.with_file_name(format!("{stem}.writes.csv"))
}

/// Envelope state as a number: 0 = attack, 1 = decay/sustain, 2 = release.
fn env_state_code(s: EnvState) -> u8 {
    match s {
        EnvState::Attack => 0,
        EnvState::DecaySustain => 1,
        EnvState::Release => 2,
    }
}

fn row(p: &Probe) -> String {
    let mut s = p.cycle.to_string();
    for v in &p.voices {
        let _ = write!(
            s,
            ",{},{},{},{},{},{},{}",
            v.acc,
            v.shift,
            v.waveform_out,
            v.env_counter,
            env_state_code(v.env_state),
            v.rate_counter,
            v.output
        );
    }
    let f = &p.filter;
    let _ = write!(
        s,
        ",{},{},{},{},{},{},{}",
        f.vhp, f.vbp, f.vlp, f.vnf, f.output, p.ext.output, p.sample
    );
    let _ = write!(
        s,
        ",{},{:.9},{:.9},{:.9}",
        u8::from(p.ext.enabled),
        p.ext.base_volts,
        p.ext.coupling_volts,
        p.ext.output_volts
    );
    let status = match p.supply.status {
        sidv_core::SupplyStatus::Applied => 0,
        sidv_core::SupplyStatus::Pending => 1,
        sidv_core::SupplyStatus::Unsupported => 2,
        sidv_core::SupplyStatus::OutOfRange => 3,
        sidv_core::SupplyStatus::InvalidRequest => 4,
        sidv_core::SupplyStatus::CapacityExceeded => 5,
    };
    let applied = p
        .supply
        .applied_volts
        .map_or(String::new(), |v| format!("{v:.9}"));
    let _ = write!(
        s,
        ",{:.9},{},{},{}",
        p.supply.requested_volts,
        applied,
        u8::from(p.supply.prepared),
        status
    );
    let solver_status = match p.solver.status {
        sidv_core::SolverStatus::Applied => 0,
        sidv_core::SolverStatus::CapacityExceeded => 1,
        sidv_core::SolverStatus::InvalidRequest => 2,
        sidv_core::SolverStatus::Unsupported => 3,
    };
    let _ = write!(
        s,
        ",{:.9},{:.9},{:.3},{}",
        p.solver.requested_range_octaves,
        p.solver.applied_range_octaves,
        p.solver.requested_substeps_per_second,
        solver_status
    );
    let evidence = match p.supply.evidence {
        sidv_core::SupplyEvidence::StockModel => "stock_model",
        sidv_core::SupplyEvidence::Extrapolated => "extrapolated",
        sidv_core::SupplyEvidence::Unavailable => "unavailable",
    };
    let _ = write!(s, ",{evidence}");
    s
}

/// Run `script` one cycle at a time and write a probe row every `every` cycles to
/// `out`, plus the script's register writes to [`writes_path`]`(out)`.
///
/// Row `c` shows the state after `c` cycles, with writes scheduled at cycle `c`
/// already applied.
pub fn trace(script: &Script, every: u64, out: &Path) -> anyhow::Result<()> {
    anyhow::ensure!(every > 0, "--every must be > 0");
    let mut sid = build_sid(script.variant, script.clock.hz(), script.rate);
    let file = std::fs::File::create(out).with_context(|| format!("creating {}", out.display()))?;
    let mut csv = std::io::BufWriter::new(file);
    writeln!(csv, "{HEADER}")?;
    let total = script.total_cycles();
    let mut writes = script.writes.iter().peekable();
    for now in 0..=total {
        while let Some(w) = writes.next_if(|w| w.cycle == now) {
            sid.write(w.reg, w.value);
        }
        if now % every == 0 {
            writeln!(csv, "{}", row(&sid.probe()))?;
        }
        if now < total {
            sid.clock();
        }
    }
    csv.flush()?;

    let wpath = writes_path(out);
    let mut w = std::io::BufWriter::new(
        std::fs::File::create(&wpath).with_context(|| format!("creating {}", wpath.display()))?,
    );
    writeln!(w, "cycle,reg,value")?;
    for x in &script.writes {
        writeln!(w, "{},{:02x},{:02x}", x.cycle, x.reg, x.value)?;
    }
    w.flush()?;
    Ok(())
}

#[cfg(test)]
mod supply_evidence_tests {
    use super::*;
    use sidv_core::{ChipConfig, ChipModel, Sid, SupplyStatus, VddSteps};
    #[test]
    fn trace_row_reports_the_real_applied_extrapolated_supply() {
        let cfg = ChipConfig::new(ChipModel::Mos6581);
        let base = cfg.circuit.mos6581.vdd;
        let mut sid = Sid::from_chip_config(&cfg);
        let index = HEADER
            .split(',')
            .position(|c| c == "supply_evidence")
            .unwrap();
        assert_eq!(row(&sid.probe()).split(',').nth(index), Some("stock_model"));
        assert_eq!(sid.set_live_vdd(base + 1.0), SupplyStatus::Pending);
        assert_eq!(row(&sid.probe()).split(',').nth(index), Some("stock_model"));
        sid.set_vdd_steps(VddSteps::prepare(&cfg, base, base + 1.0));
        assert_eq!(
            row(&sid.probe()).split(',').nth(index),
            Some("extrapolated")
        );
    }
}
