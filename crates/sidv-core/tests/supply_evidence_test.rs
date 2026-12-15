//! Evidence labels follow actual applied supply, including pending requests.
use sidv_core::{ChipConfig, ChipModel, FilterModel, Sid, SupplyEvidence, SupplyStatus, VddSteps};
#[test]
fn evidence_tracks_actual_supply_and_does_not_claim_a_measured_sweep() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let cfg = ChipConfig::new(model);
        let base = match model {
            ChipModel::Mos6581 => cfg.circuit.mos6581.vdd,
            ChipModel::Mos8580 => cfg.circuit.mos8580.vdd,
        };
        let mut sid = Sid::from_chip_config(&cfg);
        assert_eq!(sid.supply_state().evidence, SupplyEvidence::StockModel);
        assert_eq!(sid.set_live_vdd(base + 1.0), SupplyStatus::Pending);
        assert_eq!(sid.probe().supply.evidence, SupplyEvidence::StockModel);
        sid.set_vdd_steps(VddSteps::prepare(&cfg, base, base + 1.0));
        assert_eq!(sid.probe().supply.evidence, SupplyEvidence::Extrapolated);
        assert_eq!(sid.set_live_vdd(f64::NAN), SupplyStatus::InvalidRequest);
        assert_eq!(sid.probe().supply.evidence, SupplyEvidence::Extrapolated);
        assert_eq!(sid.set_live_vdd(base), SupplyStatus::Applied);
        assert_eq!(sid.probe().supply.evidence, SupplyEvidence::StockModel);
        let mut changed = cfg;
        match model {
            ChipModel::Mos6581 => changed.circuit.mos6581.vdd = base + 1.0,
            ChipModel::Mos8580 => changed.circuit.mos8580.vdd = base + 1.0,
        };
        assert_eq!(
            Sid::from_chip_config(&changed).probe().supply.evidence,
            SupplyEvidence::Extrapolated
        );
        changed.filter_model = FilterModel::Spline;
        assert_eq!(
            Sid::from_chip_config(&changed).probe().supply.evidence,
            SupplyEvidence::Unavailable
        );
    }
}
