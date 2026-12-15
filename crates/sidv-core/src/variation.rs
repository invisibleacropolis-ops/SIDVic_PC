//! Reproducible declared component tolerances; not a measured chip population.
use crate::{ChipConfig,DacParams,circuit::{Circuit6581,Circuit8580}};

/// Recipe for independent uniform multipliers around selected stock components.
#[derive(Clone,Copy,Debug,Default,PartialEq,Eq)]
pub struct ComponentVariation {
    /// Recorded seed; the algorithm is fixed integer SplitMix64, version 1.
    pub seed:u32,
    /// Maximum absolute deviation, parts per million; supported 0..=100000.
    pub tolerance_ppm:u32,
}
impl ChipConfig {
    /// Generate C1/C2, mobility and separate waveform/envelope ladder ratios
    /// from stock values. Other edits survive. Reapplying a recipe is idempotent.
    /// The caller records the recipe alongside the resulting physical values.
    pub fn with_stock_variation(mut self,recipe:ComponentVariation)->Result<Self,&'static str> {
        if recipe.tolerance_ppm>100_000 {return Err("component tolerance must be 0..100000 ppm");}
        let mut state=u64::from(recipe.seed);
        let mut factor=|| {
            state=state.wrapping_add(0x9e3779b97f4a7c15);
            let mut z=state;z=(z^(z>>30)).wrapping_mul(0xbf58476d1ce4e5b9);
            z=(z^(z>>27)).wrapping_mul(0x94d049bb133111eb);z^=z>>31;
            let unit=(z>>11) as f64/9_007_199_254_740_992.0;
            1.0+(2.0*unit-1.0)*f64::from(recipe.tolerance_ppm)*1e-6
        };
        self.circuit.mos6581.cap=Circuit6581::STOCK.cap*factor();
        self.circuit.mos6581.cap2=Circuit6581::STOCK.cap2*factor();
        self.circuit.mos6581.ucox=Circuit6581::STOCK.ucox*factor();
        self.circuit.mos8580.cap=Circuit8580::STOCK.cap*factor();
        self.circuit.mos8580.cap2=Circuit8580::STOCK.cap2*factor();
        self.circuit.mos8580.ucox=Circuit8580::STOCK.ucox*factor();
        self.dac=DacParams::for_model(self.model);self.dac.r2r_ratio*=factor();
        self.env_dac=DacParams::for_model(self.model);self.env_dac.r2r_ratio*=factor();
        Ok(self)
    }
}
