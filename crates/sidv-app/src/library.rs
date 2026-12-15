//! The patch library: patches as files on the machine's hard drive (an image file in
//! the app's data folder), read and written through the firmware's file system.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use sidv_core::circuit::WaveMixer;
use sidv_core::{AdsrMode, BoardTopology, BusLeakage, FeedbackTap, OpAmpMode};
use sidv_fw::drive::fs::{DATA, Dir, FileKind, Fs};
use sidv_fw::drive::{BLOCK, BlockDevice, DriveError, PartitionKind, find, format, partitions};
use sidv_fw::os::patch::Patch;
use sidv_fw::store::{ChipSetup, PatchFile, decode, encode};

use crate::synth::{ChipSlot, ModelChoice, Synth};

/// The drive image: 100 MiB.
pub const IMAGE_BYTES: u64 = 100 * 1024 * 1024;

/// `SIDV_DRIVE`, or `%APPDATA%\SIDVicious\drive\hd0.img`.
pub fn drive_path() -> PathBuf {
    if let Some(p) = std::env::var_os("SIDV_DRIVE") {
        return PathBuf::from(p);
    }
    let base = std::env::var_os("APPDATA").map_or_else(|| PathBuf::from("."), PathBuf::from);
    base.join("SIDVicious").join("drive").join("hd0.img")
}

/// The drive image file as the machine's block device.
pub struct ImageDevice {
    file: File,
    blocks: u32,
}

fn image_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Permit external readers, but prevent competing image writers.
        options.share_mode(1); // FILE_SHARE_READ
    }
    options
}

impl ImageDevice {
    /// Open the image, or create and format it when there is none.
    pub fn open_or_create(path: &Path) -> Result<Self, String> {
        let new = !path.exists();
        if new && let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let (file, new) = match image_options().create_new(true).open(path) {
            Ok(file) => (file, true),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists =>
                (image_options().open(path).map_err(|e| format!("{}: {e}", path.display()))?, false),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        if new {
            file.set_len(IMAGE_BYTES).map_err(|e| e.to_string())?;
        }
        let len = file.metadata().map_err(|e| e.to_string())?.len();
        if len < 64 * BLOCK as u64 || len % BLOCK as u64 != 0 {
            return Err(format!("{}: not a drive image ({len} bytes)", path.display()));
        }
        let blocks = u32::try_from(len / BLOCK as u64).map_err(|_| format!("{}: drive image too large", path.display()))?;
        let mut dev = Self { file, blocks };
        if new {
            format(&mut dev).map_err(|e| format!("formatting the drive: {e:?}"))?;
        }
        partitions(&mut dev).map_err(|e| format!("{}: {e:?}", path.display()))?;
        Ok(dev)
    }
}

impl BlockDevice for ImageDevice {
    fn blocks(&self) -> u32 {
        self.blocks
    }

    fn read(&mut self, block: u32, buf: &mut [u8; BLOCK]) -> Result<(), DriveError> {
        if block >= self.blocks { return Err(DriveError::Io); }
        self.file.seek(SeekFrom::Start(u64::from(block) * BLOCK as u64)).map_err(|_| DriveError::Io)?;
        self.file.read_exact(buf).map_err(|_| DriveError::Io)
    }

    fn write(&mut self, block: u32, buf: &[u8; BLOCK]) -> Result<(), DriveError> {
        if block >= self.blocks { return Err(DriveError::Io); }
        self.file.seek(SeekFrom::Start(u64::from(block) * BLOCK as u64)).map_err(|_| DriveError::Io)?;
        self.file.write_all(buf).map_err(|_| DriveError::Io)
    }

    fn flush(&mut self) -> Result<(), DriveError> {
        self.file.sync_data().map_err(|_| DriveError::Io)
    }
}


// ---- chip setups

type Get = Box<dyn Fn(&ChipSlot) -> Option<f64>>;
type Set = Box<dyn Fn(&mut ChipSlot, f64)>;

/// Chip field IDs are independent of parameter-registry IDs and the SVP header.
const MIXER: u8 = 7;
const DAC_WL0: u8 = 67;
const SETUP_REVISION: u8 = 87;
const CURRENT_SETUP_REVISION: f64 = 2.0;

fn mixer_code(m: WaveMixer) -> f64 {
    match m { WaveMixer::Stock => 0.0, WaveMixer::StrongPs => 1.0, WaveMixer::Summed => 2.0 }
}

fn mixer_from_code(v: f64) -> Option<WaveMixer> {
    match v { 0.0 => Some(WaveMixer::Stock), 1.0 => Some(WaveMixer::StrongPs),
        2.0 => Some(WaveMixer::Summed), _ => None }
}

fn adsr_code(m: AdsrMode) -> f64 {
    match m { AdsrMode::Vintage => 0.0, AdsrMode::Fantasy => 1.0 }
}

fn adsr_from_code(v: f64) -> Option<AdsrMode> {
    match v { 0.0 => Some(AdsrMode::Vintage), 1.0 => Some(AdsrMode::Fantasy), _ => None }
}

fn leakage_code(l: BusLeakage) -> f64 {
    match l { BusLeakage::VintageCycles => 0.0, BusLeakage::PhysicalTime => 1.0, BusLeakage::ZeroDrift => 2.0 }
}

fn leakage_from_code(v: f64) -> Option<BusLeakage> {
    match v { 0.0 => Some(BusLeakage::VintageCycles), 1.0 => Some(BusLeakage::PhysicalTime),
        2.0 => Some(BusLeakage::ZeroDrift), _ => None }
}

fn opamp_code(m: OpAmpMode) -> f64 {
    match m { OpAmpMode::Vintage => 0.0, OpAmpMode::Fantasy => 1.0 }
}

fn opamp_from_code(v: f64) -> Option<OpAmpMode> {
    match v { 0.0 => Some(OpAmpMode::Vintage), 1.0 => Some(OpAmpMode::Fantasy), _ => None }
}

fn board_topology_code(t: BoardTopology) -> f64 {
    match t { BoardTopology::VintageLinear => 0.0, BoardTopology::FantasyStudio => 1.0, BoardTopology::FullC64 => 2.0 }
}

fn board_topology_from_code(v: f64) -> Option<BoardTopology> {
    match v { 0.0 => Some(BoardTopology::VintageLinear), 1.0 => Some(BoardTopology::FantasyStudio),
        2.0 => Some(BoardTopology::FullC64), _ => None }
}

fn feedback_tap_code(t: FeedbackTap) -> f64 {
    match t { FeedbackTap::PreBoard => 0.0, FeedbackTap::PostBoardJack => 1.0 }
}

fn feedback_tap_from_code(v: f64) -> Option<FeedbackTap> {
    match v { 0.0 => Some(FeedbackTap::PreBoard), 1.0 => Some(FeedbackTap::PostBoardJack), _ => None }
}

// Explicit file IDs; UI choice ordering is not a serialization contract.
fn model_code(m: ModelChoice) -> u8 {
    match m { ModelChoice::Ekv6581 => 0, ModelChoice::Spline6581 => 1,
        ModelChoice::M8580 => 2, ModelChoice::Spline8580 => 3 }
}

fn model_from_code(v: u8) -> Option<ModelChoice> {
    match v { 0 => Some(ModelChoice::Ekv6581), 1 => Some(ModelChoice::Spline6581),
        2 => Some(ModelChoice::M8580), 3 => Some(ModelChoice::Spline8580), _ => None }
}

/// Per-chip losses/defaults encountered when interpreting stored circuit fields.
/// Notices describe what the file can establish, never an inferred lost choice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SetupMigration {
    pub legacy_components: bool,
    pub legacy_mixer: bool,
    pub defaulted_dac_wl0: bool,
    pub unknown_model: bool,
    pub model_metadata_mismatch: bool,
    pub unknown_mixer: bool,
    pub unsupported_revision: bool,
    pub legacy_output: bool,
    pub corrected_output: bool,
}

impl SetupMigration {
    pub fn is_empty(self) -> bool { self == Self::default() }
}

fn stored(s: &ChipSetup, id: u8) -> Option<f64> {
    s.values().iter().rev().find(|(key, _)| *key == id).map(|(_, value)| *value)
}

/// Every value of a chip slot with its field id. The ids are the file format: never
/// reuse or renumber one; add new values with new ids.
fn fields() -> Vec<(u8, Get, Set)> {
    macro_rules! f {
        ($id:expr, |$s:ident| $get:expr, |$t:ident, $v:ident| $set:expr) => {
            ($id, Box::new(move |$s: &ChipSlot| $get) as Get, Box::new(move |$t: &mut ChipSlot, $v: f64| $set) as Set)
        };
    }
    let bit = |b: bool| f64::from(u8::from(b));
    let mut v: Vec<(u8, Get, Set)> = vec![
        f!(1, |s| Some(s.curve), |s, v| s.curve = v),
        f!(2, |s| Some(s.bias), |s, v| s.bias = v),
        // ID 3 was the lossy wave-stack Boolean. It remains decode-only.
        f!(3, |_s| None, |s, v| s.circuit.wave_mixer = if v != 0.0 { WaveMixer::Summed } else { WaveMixer::Stock }),
        f!(4, |s| Some(s.circuit.ext_feedback), |s, v| s.circuit.ext_feedback = v),
        f!(5, |s| Some(s.circuit.clock_bend), |s, v| s.circuit.clock_bend = v),
        f!(6, |s| Some(s.circuit.res_drive), |s, v| s.circuit.res_drive = v),
        f!(MIXER, |s| Some(mixer_code(s.circuit.wave_mixer)), |s, v| s.circuit.wave_mixer = mixer_from_code(v).unwrap_or(WaveMixer::Stock)),
        f!(10, |s| Some(s.circuit.mos6581.vdd), |s, v| s.circuit.mos6581.vdd = v),
        f!(11, |s| Some(s.circuit.mos6581.vth), |s, v| s.circuit.mos6581.vth = v),
        f!(12, |s| Some(s.circuit.mos6581.cap), |s, v| s.circuit.mos6581.cap = v),
        f!(13, |s| Some(s.circuit.mos6581.ucox), |s, v| s.circuit.mos6581.ucox = v),
        f!(14, |s| Some(s.circuit.mos6581.wl_vcr), |s, v| s.circuit.mos6581.wl_vcr = v),
        f!(15, |s| Some(s.circuit.mos6581.wl_snake), |s, v| s.circuit.mos6581.wl_snake = v),
        f!(16, |s| Some(s.circuit.mos6581.dac_zero), |s, v| s.circuit.mos6581.dac_zero = v),
        f!(17, |s| Some(s.circuit.mos6581.dac_scale), |s, v| s.circuit.mos6581.dac_scale = v),
        f!(18, |s| Some(s.circuit.mos6581.voice_range), |s, v| s.circuit.mos6581.voice_range = v),
        f!(19, |s| Some(s.circuit.mos6581.voice_dc), |s, v| s.circuit.mos6581.voice_dc = v),
        f!(20, |s| Some(s.circuit.mos6581.voice_dc_env), |s, v| s.circuit.mos6581.voice_dc_env = v),
        f!(21, |s| Some(s.circuit.mos6581.mixer_tr_ratio), |s, v| s.circuit.mos6581.mixer_tr_ratio = v),
        f!(22, |s| Some(s.circuit.mos6581.mixer_ratio), |s, v| s.circuit.mos6581.mixer_ratio = v),
        f!(23, |s| Some(s.circuit.mos6581.volume_div), |s, v| s.circuit.mos6581.volume_div = v),
        f!(24, |s| Some(s.circuit.mos6581.ext_in_gain), |s, v| s.circuit.mos6581.ext_in_gain = v),
        f!(50, |s| Some(s.circuit.mos8580.vdd), |s, v| s.circuit.mos8580.vdd = v),
        f!(51, |s| Some(s.circuit.mos8580.vth), |s, v| s.circuit.mos8580.vth = v),
        f!(52, |s| Some(s.circuit.mos8580.vref), |s, v| s.circuit.mos8580.vref = v),
        f!(53, |s| Some(s.circuit.mos8580.cap), |s, v| s.circuit.mos8580.cap = v),
        f!(54, |s| Some(s.circuit.mos8580.ucox), |s, v| s.circuit.mos8580.ucox = v),
        f!(55, |s| Some(s.circuit.mos8580.voice_range), |s, v| s.circuit.mos8580.voice_range = v),
        f!(56, |s| Some(s.circuit.mos8580.mixer_ratio), |s, v| s.circuit.mos8580.mixer_ratio = v),
        f!(57, |s| Some(s.circuit.mos8580.volume_div), |s, v| s.circuit.mos8580.volume_div = v),
        f!(58, |s| Some(s.circuit.mos8580.ext_in_gain), |s, v| s.circuit.mos8580.ext_in_gain = v),
        f!(DAC_WL0, |s| Some(s.circuit.mos8580.dac_wl0), |s, v| s.circuit.mos8580.dac_wl0 = v),
        // DAC presence; old board presence (80) is decode-only in meaning. New
        // saves always declare a board and the output-stage revision (86).
        f!(70, |s| Some(bit(s.dac.is_some())), |s, v| {
            let model = s.chip_model();
            s.dac = (v != 0.0).then(|| sidv_core::DacParams::for_model(model));
        }),
        f!(71, |s| s.dac.map(|d| d.r2r_ratio), |s, v| if let Some(d) = &mut s.dac {
            d.r2r_ratio = v
        }),
        f!(72, |s| s.dac.map(|d| d.leakage), |s, v| if let Some(d) = &mut s.dac {
            d.leakage = v
        }),
        f!(73, |s| s.dac.map(|d| bit(d.terminated)), |s, v| if let Some(d) = &mut s.dac {
            d.terminated = v != 0.0
        }),
        f!(80, |_s| Some(1.0), |_s, _v| {}),
        f!(81, |s| Some(s.board.load_ohms), |s, v| s.board.load_ohms = v),
        f!(82, |s| Some(s.board.c_lp), |s, v| s.board.c_lp = v),
        f!(83, |s| Some(bit(s.board.modulator)), |s, v| s.board.modulator = v != 0.0),
        f!(84, |s| Some(s.board.r_base), |s, v| s.board.r_base = v),
        f!(85, |s| Some(s.board.c_out), |s, v| s.board.c_out = v),
        f!(86, |_s| Some(1.0), |_s, _v| {}),
        // P04 fields are new stable IDs; old tied/shared values stay decodeable.
        f!(90, |s| Some(s.circuit.mos6581.cap2), |s,v| s.circuit.mos6581.cap2=v),
        f!(91, |s| Some(s.circuit.mos8580.cap2), |s,v| s.circuit.mos8580.cap2=v),
        f!(92, |s| Some(bit(s.env_dac.is_some())), |s,v| s.env_dac=(v!=0.0).then(||sidv_core::DacParams::for_model(s.chip_model()))),
        f!(93, |s| s.env_dac.map(|d|d.r2r_ratio), |s,v| if let Some(d)=&mut s.env_dac {d.r2r_ratio=v}),
        f!(94, |s| s.env_dac.map(|d|d.leakage), |s,v| if let Some(d)=&mut s.env_dac {d.leakage=v}),
        f!(95, |s| s.env_dac.map(|d|bit(d.terminated)), |s,v| if let Some(d)=&mut s.env_dac {d.terminated=v!=0.0}),
        f!(96, |s| Some(f64::from(s.variation.seed)), |s,v| s.variation.seed=v as u32),
        f!(97, |s| Some(f64::from(s.variation.tolerance_ppm)), |s,v| s.variation.tolerance_ppm=v as u32),
        f!(98, |s| Some(bit(s.link_caps)), |s,v| s.link_caps=v!=0.0),
        // Phase 2 fantasy digital front-end and 6581 cutoff DAC fields.
        f!(100, |s| Some(adsr_code(s.circuit.adsr_mode)), |s,v| s.circuit.adsr_mode = adsr_from_code(v).unwrap_or(AdsrMode::Vintage)),
        f!(101, |s| Some(leakage_code(s.circuit.bus_leakage)), |s,v| s.circuit.bus_leakage = leakage_from_code(v).unwrap_or(BusLeakage::VintageCycles)),
        f!(102, |s| Some(bit(s.circuit.dac_balanced)), |s,v| s.circuit.dac_balanced = v != 0.0),
        f!(103, |s| Some(s.circuit.mos6581.cutoff_dac.r2r_ratio), |s,v| s.circuit.mos6581.cutoff_dac.r2r_ratio = v),
        f!(104, |s| Some(s.circuit.mos6581.cutoff_dac.leakage), |s,v| s.circuit.mos6581.cutoff_dac.leakage = v),
        f!(105, |s| Some(bit(s.circuit.mos6581.cutoff_dac.terminated)), |s,v| s.circuit.mos6581.cutoff_dac.terminated = v != 0.0),
        // Phase 3 continuous analytic fantasy op-amp mode.
        f!(106, |s| Some(opamp_code(s.circuit.opamp_mode)), |s,v| s.circuit.opamp_mode = opamp_from_code(v).unwrap_or(OpAmpMode::Vintage)),
        // Phase 4 output board topology, jack feedback tap, and stereo console strip.
        f!(107, |s| Some(board_topology_code(s.board.topology)), |s,v| s.board.topology = board_topology_from_code(v).unwrap_or(BoardTopology::VintageLinear)),
        f!(108, |s| Some(feedback_tap_code(s.circuit.feedback_tap)), |s,v| s.circuit.feedback_tap = feedback_tap_from_code(v).unwrap_or(FeedbackTap::PreBoard)),
        f!(109, |s| Some(s.pan), |s,v| s.pan = v),
        f!(110, |s| Some(s.gain), |s,v| s.gain = v),
    ];
    // The 6581's resonance table (16), the 8580's resonance networks (4 + 4).
    for k in 0..16usize {
        v.push(f!(25 + k as u8, |s| Some(s.circuit.mos6581.resonance[k]), |s, v| s.circuit.mos6581.resonance[k] = v));
    }
    for k in 0..4usize {
        v.push(f!(59 + k as u8, |s| Some(s.circuit.mos8580.res_feedback[k]), |s, v| s.circuit.mos8580.res_feedback[k] = v));
        v.push(f!(63 + k as u8, |s| Some(s.circuit.mos8580.res_input[k]), |s, v| s.circuit.mos8580.res_input[k] = v));
    }
    v.sort_by_key(|f| f.0);
    v
}

impl ChipSlot {
    /// The setup a patch file stores: the model and every value that differs from a
    /// stock chip of that model, plus mandatory board/revision markers.
    pub fn setup(&self) -> ChipSetup {
        let model = model_code(self.model);
        let mut s = ChipSetup { model, physical: self.model.is_physical(), ..ChipSetup::default() };
        s.push(80, 1.0);
        s.push(86, 1.0);
        s.push(MIXER, mixer_code(self.circuit.wave_mixer));
        s.push(SETUP_REVISION, CURRENT_SETUP_REVISION);
        s.push(90,self.circuit.mos6581.cap2);
        s.push(91,self.circuit.mos8580.cap2);
        s.push(92,f64::from(u8::from(self.env_dac.is_some())));
        let stock = ChipSlot { model: self.model, ..ChipSlot::default() };
        for (id, get, _) in fields() {
            if ![MIXER,90,91,92].contains(&id) && let Some(v) = get(self)
                && get(&stock) != Some(v)
            {
                s.push(id, v);
            }
        }
        s
    }

    /// A chip slot from a stored setup (unknown field ids are skipped).
    pub fn from_setup(s: &ChipSetup) -> ChipSlot {
        Self::from_setup_with_migration(s).0
    }

    /// Interpret known fields in dependency order, independently of file ordering.
    /// Explicit enum wins over legacy Boolean; DAC presence precedes DAC values.
    pub fn from_setup_with_migration(s: &ChipSetup) -> (ChipSlot, SetupMigration) {
        Self::try_from_setup_with_migration(s).expect("invalid stored chip configuration")
    }

    /// Validate all numeric fields before interpretation/preparation, retaining
    /// explicit legacy/unknown-code migration notices from the existing format.
    pub fn try_from_setup_with_migration(s: &ChipSetup) -> Result<(ChipSlot, SetupMigration), String> {
        if s.count > s.values.len() { return Err("chip.fields.count".into()); }
        for (id, value) in s.values() {
            if !value.is_finite() { return Err(format!("chip.field[{id}]: value must be finite")); }
            if [3,70,73,80,83,92,95,98,102,105].contains(id) && ![0.0,1.0].contains(value) { return Err(format!("chip.field[{id}]: Boolean must be 0 or 1")); }
            if *id == 100 && adsr_from_code(*value).is_none() { return Err("chip.adsr_mode".into()); }
            if *id == 101 && leakage_from_code(*value).is_none() { return Err("chip.bus_leakage".into()); }
            if *id == 106 && opamp_from_code(*value).is_none() { return Err("chip.opamp_mode".into()); }
            if *id == 107 && board_topology_from_code(*value).is_none() { return Err("chip.board.topology".into()); }
            if *id == 108 && feedback_tap_from_code(*value).is_none() { return Err("chip.feedback_tap".into()); }
            if *id == 109 && !(-1.0..=1.0).contains(value) { return Err("chip.pan".into()); }
            if *id == 110 && !(0.0..=2.0).contains(value) { return Err("chip.gain".into()); }
            if *id==96 && (value.fract()!=0.0 || !(0.0..=f64::from(u32::MAX)).contains(value)) {return Err("chip.variation.seed".into());}
            if *id==97 && (value.fract()!=0.0 || !(0.0..=100_000.0).contains(value)) {return Err("chip.variation.tolerance_ppm".into());}
        }
        let known_model = model_from_code(s.model);
        let model = known_model.unwrap_or(ModelChoice::Ekv6581);
        let mut c = ChipSlot { model, ..ChipSlot::default() };
        for (id, _, set) in fields() {
            if let Some(v) = stored(s, id) {
                set(&mut c, v);
            }
        }
        let revision = stored(s, SETUP_REVISION);
        if revision==Some(CURRENT_SETUP_REVISION) && [90,91,92].iter().any(|id|stored(s,*id).is_none()) {return Err("chip.components: missing current-format fields".into());}
        let legacy_components=stored(s,90).is_none() || stored(s,91).is_none() || stored(s,92).is_none();
        if stored(s,90).is_none() {c.circuit.mos6581.cap2=c.circuit.mos6581.cap;}
        if stored(s,91).is_none() {c.circuit.mos8580.cap2=c.circuit.mos8580.cap;}
        if stored(s,92).is_none() {c.env_dac=c.dac;}
        let legacy_output = stored(s, 80).is_none_or(|v| v == 0.0);
        let report = SetupMigration {
            legacy_components,
            legacy_mixer: stored(s, MIXER).is_none(),
            defaulted_dac_wl0: stored(s, DAC_WL0).is_none() && ![Some(1.0),Some(CURRENT_SETUP_REVISION)].contains(&revision),
            unknown_model: known_model.is_none(),
            model_metadata_mismatch: known_model.is_some() && s.physical != model.is_physical(),
            unknown_mixer: stored(s, MIXER).is_some_and(|v| mixer_from_code(v).is_none()),
            unsupported_revision: revision.is_some_and(|v| v != 1.0 && v != CURRENT_SETUP_REVISION),
            legacy_output,
            corrected_output: !legacy_output && stored(s, 86).is_none_or(|v| v < 1.0),
        };
        let mut config = c.config();
        if let Some(value)=stored(s,93) {config.env_dac.r2r_ratio=value;}
        if let Some(value)=stored(s,94) {config.env_dac.leakage=value;}
        // Disabled DAC fields must not hide invalid values for later activation.
        if let Some(value) = stored(s, 71) { config.dac.r2r_ratio = value; }
        if let Some(value) = stored(s, 72) { config.dac.leakage = value; }
        sidv_core::CheckedConfig::new(config).map_err(|e| e.to_string())?;
        Ok((c, report))
    }
}

// ---- the library

/// Days since 2026-01-01 (a file's modified stamp).
fn today() -> u16 {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    (secs.saturating_sub(1_767_225_600) / 86_400).min(u64::from(u16::MAX)) as u16
}

fn err(e: DriveError) -> String {
    match e {
        DriveError::InvalidField(field) => format!("invalid patch field: {field}"),
        DriveError::Full => "the PATCHES partition is full".into(),
        DriveError::NotFound => "not found".into(),
        DriveError::Exists => "that name is taken".into(),
        DriveError::BadName => "names are 1-24 plain characters".into(),
        DriveError::NotEmpty => "the folder is not empty".into(),
        e => format!("drive error: {e:?}"),
    }
}

/// The biggest patch file read (patches are a few hundred bytes).
const MAX_FILE: usize = 64 * 1024;

pub struct Library {
    dev: ImageDevice,
    path: PathBuf,
    load_notice: Option<String>,
    load_migrations: Vec<SetupMigration>,
}

impl Library {
    pub fn open(path: &Path) -> Result<Self, String> {
        let mut dev = ImageDevice::open_or_create(path)?;
        find(&mut dev, PartitionKind::Patches).map_err(err)?;
        Ok(Self { dev, path: path.to_path_buf(), load_notice: None, load_migrations: Vec::new() })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Run `f` on the mounted PATCHES partition in `folder` ("" = the root).
    fn with<T>(&mut self, folder: &str, f: impl FnOnce(&mut Fs<'_, ImageDevice>, Dir) -> Result<T, DriveError>) -> Result<T, String> {
        let part = find(&mut self.dev, PartitionKind::Patches).map_err(err)?;
        let mut fs = Fs::mount(&mut self.dev, part).map_err(err)?;
        let dir = if folder.is_empty() { fs.root() } else { fs.open_dir(fs.root(), folder).map_err(err)? };
        f(&mut fs, dir).map_err(err)
    }

    /// Free space on the PATCHES partition.
    pub fn free_bytes(&mut self) -> u64 {
        self.with("", |fs, _| Ok(u64::from(fs.free_blocks()) * DATA as u64)).unwrap_or(0)
    }

    /// "" (the root) and every folder.
    pub fn folders(&mut self) -> Result<Vec<String>, String> {
        let mut out = vec![String::new()];
        self.with("", |fs, root| {
            fs.list(root, |e| {
                if e.kind == FileKind::Dir {
                    out.push(e.name_str().to_string());
                }
            })
        })?;
        Ok(out)
    }

    /// The patches in `folder`: (name, bytes).
    pub fn patches(&mut self, folder: &str) -> Result<Vec<(String, u32)>, String> {
        let mut out = Vec::new();
        self.with(folder, |fs, dir| {
            fs.list(dir, |e| {
                if e.kind == FileKind::Patch {
                    out.push((e.name_str().to_string(), e.size));
                }
            })
        })?;
        Ok(out)
    }

    pub fn save(&mut self, folder: &str, name: &str, patch: &Patch, chips: &[ChipSlot]) -> Result<(), String> {
        sidv_fw::validation::patch(patch).map_err(|e| e.to_string())?;
        if chips.len() > 8 { return Err("chips.count exceeds 8".into()); }
        for chip in chips { sidv_core::CheckedConfig::new(chip.config()).map_err(|e| e.to_string())?; }
        let mut f = PatchFile { patch: *patch, ..PatchFile::default() };
        let n = name.len().min(24);
        f.name[..n].copy_from_slice(&name.as_bytes()[..n]);
        for (i, c) in chips.iter().take(f.chips.len()).enumerate() {
            f.chips[i] = c.setup();
        }
        f.chip_count = chips.len().min(f.chips.len());
        let mut buf = vec![0u8; MAX_FILE];
        let len = encode(&f, &mut buf).map_err(err)?;
        let day = today();
        self.with(folder, |fs, dir| fs.write_file(dir, name, FileKind::Patch, &buf[..len], day))
    }

    fn raw(&mut self, folder: &str, name: &str) -> Result<Vec<u8>, String> {
        let mut buf = vec![0u8; MAX_FILE];
        let n = self.with(folder, |fs, dir| fs.read_file(dir, name, &mut buf))?;
        buf.truncate(n);
        Ok(buf)
    }

    pub fn load(&mut self, folder: &str, name: &str) -> Result<(Patch, Vec<ChipSlot>), String> {
        self.load_notice = None;
        self.load_migrations.clear();
        let f = decode(&self.raw(folder, name)?).map_err(err)?;
        let mut chips = Vec::with_capacity(f.chip_count);
        let mut notices = Vec::new();
        for (i, setup) in f.chips[..f.chip_count].iter().enumerate() {
            let (chip, report) = ChipSlot::try_from_setup_with_migration(setup).map_err(|e| format!("SID {}: {e}", i+1))?;
            let mut messages = Vec::new();
            if report.legacy_components {
                messages.push("Component migration: old paired capacitors become two equal components; the old shared DAC configuration initializes both independent ladders. New edits are independent. Output now uses physical-voltage calibration without the retired PCM limiter/chip-count averaging.".to_string());
            }
            if report.legacy_output {
                messages.push("Output-stage migration: the retired RC stage is replaced by the physical C64 board. Bass response and level may change.".to_string());
            } else if report.corrected_output {
                messages.push("Output-stage migration: capacitor timing and the RF load reduction were corrected. Saved board components are retained; bass response and level may change.".to_string());
            }
            if report.legacy_mixer {
                messages.push(format!("Legacy mixer Boolean decoded as {:?}. Strong P+S was not encoded and cannot be recovered from this file.", chip.circuit.wave_mixer));
            }
            if report.defaulted_dac_wl0 {
                messages.push("8580 dac_wl0 was absent; using stock 0.00615. An old custom weight cannot be recovered from this file.".to_string());
            }
            if report.unknown_model {
                messages.push(format!("Unknown chip model ID {}; using physical 6581. The original chip family cannot be determined.", setup.model));
            }
            if report.model_metadata_mismatch {
                messages.push("Chip model metadata disagrees; the stable model ID takes precedence over the physical flag.".to_string());
            }
            if report.unknown_mixer {
                messages.push("Unknown mixer value; using Stock. The stored choice is unsupported.".to_string());
            }
            if report.unsupported_revision {
                messages.push("Unsupported chip-setup revision; known fields were loaded and unknown fields skipped.".to_string());
            }
            if !messages.is_empty() { notices.push(format!("SID {}: {}", i + 1, messages.join(" "))); }
            chips.push(chip);
            self.load_migrations.push(report);
        }
        if !notices.is_empty() { self.load_notice = Some(notices.join(" ")); }
        Ok((f.patch, chips))
    }

    /// A format/sound migration notice from the most recent successful load.
    pub fn load_notice(&self) -> Option<&str> {
        self.load_notice.as_deref()
    }

    /// One report per stored chip on the last successful load; cleared on failure.
    pub fn load_migrations(&self) -> &[SetupMigration] {
        &self.load_migrations
    }

    pub fn mkdir(&mut self, name: &str) -> Result<(), String> {
        self.with("", |fs, root| fs.mkdir(root, name).map(|_| ()))
    }

    pub fn rename(&mut self, folder: &str, from: &str, to: &str) -> Result<(), String> {
        self.with(folder, |fs, dir| fs.rename(dir, from, to))
    }

    /// Delete a patch, or (in the root) an empty folder.
    pub fn delete(&mut self, folder: &str, name: &str) -> Result<(), String> {
        self.with(folder, |fs, dir| fs.delete(dir, name))
    }

    /// Copy a patch out to a Windows file.
    pub fn export(&mut self, folder: &str, name: &str, to: &Path) -> Result<(), String> {
        let bytes = self.raw(folder, name)?;
        std::fs::write(to, bytes).map_err(|e| format!("{}: {e}", to.display()))
    }

    /// Copy a patch file from Windows into `folder`; returns its name (the one stored
    /// in the file, else the file's name).
    pub fn import(&mut self, from: &Path, folder: &str) -> Result<String, String> {
        let bytes = crate::input::read_file(from, MAX_FILE)?;
        let f = decode(&bytes).map_err(err)?;
        for (i, setup) in f.chips[..f.chip_count].iter().enumerate() {
            ChipSlot::try_from_setup_with_migration(setup).map_err(|e| format!("SID {}: {e}", i+1))?;
        }
        let stored = f.name.iter().position(|&b| b == 0).map_or(&f.name[..], |n| &f.name[..n]);
        let name = match std::str::from_utf8(stored) {
            Ok(s) if !s.is_empty() => s.to_string(),
            _ => from.file_stem().map_or("IMPORTED".into(), |s| s.to_string_lossy().chars().take(24).collect()),
        };
        let day = today();
        self.with(folder, |fs, dir| fs.write_file(dir, &name, FileKind::Patch, &bytes, day))?;
        Ok(name)
    }
}

impl Synth {
    /// Put a loaded patch into `slot`: its sound, and its chip setups onto the slot's
    /// chips in order (the last setup repeats on extra chips; extra setups are left).
    pub fn load_patch(&mut self, slot: usize, patch: Patch, chips: Vec<ChipSlot>, emit: &mut impl FnMut(crate::engine::EngineCommand)) {
        let check = || -> Result<(), String> {
            if slot >= self.patches.len() || chips.len() > 8 { return Err("patch.slot/count".into()); }
            sidv_fw::validation::patch(&patch).map_err(|e| e.to_string())?;
            for chip in &chips { sidv_core::CheckedConfig::new(chip.config()).map_err(|e| e.to_string())?; }
            Ok(())
        };
        if let Err(error) = check() { self.configuration_error = Some(error); return; }
        self.patches[slot] = patch;
        if let Some(last) = chips.last().copied() {
            for (k, c) in self.slot_chips(slot).into_iter().enumerate() {
                let new = chips.get(k).copied().unwrap_or(last);
                let old = self.chips[c];
                if new != old {
                    self.commit_chip(c, old, new, true, false, emit);
                }
            }
        }
    }
}
