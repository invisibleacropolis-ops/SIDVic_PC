//! Render a PSID/RSID tune through the C64 machine to mono audio plus the SID
//! write log, and the tune write-log goldens.

use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Serialize;
use sidv_c64::{
    ClockPref, ModelPref, SidFile, SidKind, SidWrite, Tune, TuneEvent, TuneOptions, VideoStandard, mix_mono,
};
use sidv_core::{ChipConfig, ChipModel};

use crate::golden::repo_root;
use crate::render::chip_config;
use crate::script::Variant;

/// Seconds rendered for the write-log goldens.
pub const TUNE_GOLDEN_SECONDS: f64 = 2.0;
/// Sample rate of the write-log goldens.
const GOLDEN_RATE: u32 = 48_000;

/// A rendered tune.
pub struct TuneRender {
    /// Physical mono summer output, before the explicit file PCM boundary.
    pub volts: Vec<f64>,
    /// Mono audio at `rate`: exactly `round(seconds * rate)` samples.
    pub audio: Vec<i16>,
    /// Every SID write the tune made while rendering, oldest first.
    pub writes: Vec<SidWrite>,
    /// What the watchdog noticed.
    pub events: Vec<TuneEvent>,
    /// Sample rate of `audio`.
    pub rate: u32,
}

/// Facts about a render, for the one-line JSON summary.
pub struct RenderInfo {
    /// Song played, 1-based.
    pub song: u16,
    /// Songs in the file.
    pub songs: u16,
    /// Video standard used.
    pub video: VideoStandard,
    /// SID chips in the machine.
    pub sids: usize,
}

/// A [`TuneEvent`] in serializable form (`{"event": "Jammed", "pc": ..}`).
#[derive(Serialize)]
#[serde(tag = "event")]
pub enum EventJson {
    InitReturned { cycle: u64 },
    InitDidNotReturn { after_frames: u32 },
    Jammed { pc: u16, cycle: u64 },
    PlayOverrun { frames: u32 },
}

impl From<&TuneEvent> for EventJson {
    fn from(e: &TuneEvent) -> Self {
        match *e {
            TuneEvent::InitReturned { cycle } => Self::InitReturned { cycle },
            TuneEvent::InitDidNotReturn { after_frames } => Self::InitDidNotReturn { after_frames },
            TuneEvent::Jammed { pc, cycle } => Self::Jammed { pc, cycle },
            TuneEvent::PlayOverrun { frames } => Self::PlayOverrun { frames },
        }
    }
}

/// The JSON line `sidv render` prints: `{song, songs, video, sids, events}`.
#[derive(Serialize)]
pub struct RenderSummary {
    pub song: u16,
    pub songs: u16,
    pub video: &'static str,
    pub sids: usize,
    pub events: Vec<EventJson>,
}

impl RenderSummary {
    pub fn new(info: &RenderInfo, events: &[TuneEvent]) -> Self {
        Self {
            song: info.song,
            songs: info.songs,
            video: video_name(info.video),
            sids: info.sids,
            events: events.iter().map(EventJson::from).collect(),
        }
    }
}

fn video_name(v: VideoStandard) -> &'static str {
    match v {
        VideoStandard::Pal => "PAL",
        VideoStandard::Ntsc => "NTSC",
    }
}

/// Render `seconds` of `path` at `rate`; see [`render_tune_info`].
pub fn render_tune(
    path: &Path,
    song: Option<u16>,
    seconds: f64,
    variant: Option<Variant>,
    rate: u32,
) -> anyhow::Result<TuneRender> {
    Ok(render_tune_info(path, song, seconds, variant, rate)?.0)
}

/// Load the tune at `path` into a ready-to-run machine (see [`render_tune_info`]
/// for what `song`, `variant` and `rate` mean).
pub fn load_tune(
    path: &Path,
    song: Option<u16>,
    variant: Option<Variant>,
    rate: u32,
) -> anyhow::Result<(Tune, RenderInfo)> {
    anyhow::ensure!((8_000..=192_000).contains(&rate), "--rate must be 8000..192000");
    let file = SidFile::load(path).with_context(|| format!("{}: bad SID file", path.display()))?;
    let songs = file.songs;
    if let Some(s) = song {
        anyhow::ensure!((1..=songs).contains(&s), "song {s} is out of range: the file's songs are 1..={songs}");
    }
    let video = match file.clock {
        ClockPref::Ntsc => VideoStandard::Ntsc,
        _ => VideoStandard::Pal,
    };
    let clock = video.clock_hz();
    let models = file
        .sid_models
        .iter()
        .map(|&pref| match variant {
            Some(v) => chip_config(v, clock, rate),
            None => {
                let mut cfg = ChipConfig::new(match pref {
                    ModelPref::Mos8580 => ChipModel::Mos8580,
                    _ => ChipModel::Mos6581,
                });
                cfg.clock_freq = clock;
                cfg.sample_freq = rate;
                cfg
            }
        })
        .collect();
    let sids = file.sid_addresses.len();
    let tune = Tune::load(file, &TuneOptions { song, video: Some(video), models })
        .with_context(|| path.display().to_string())?;
    let info = RenderInfo { song: tune.song, songs, video, sids };
    Ok((tune, info))
}

/// Render `seconds` of the tune at `path` (song `song`, default the file's
/// start song) to `round(seconds * rate)` mono samples.
///
/// `variant` replaces every SID's model and filter; without it each chip is the
/// tune's own choice at the given `rate`. Watchdog events (a JAM, a play routine
/// that never returns) do not stop the render and are not errors.
pub fn render_tune_info(
    path: &Path,
    song: Option<u16>,
    seconds: f64,
    variant: Option<Variant>,
    rate: u32,
) -> anyhow::Result<(TuneRender, RenderInfo)> {
    anyhow::ensure!(seconds.is_finite() && (0.0..=3600.0).contains(&seconds), "--seconds must be 0..3600");
    let (mut tune, info) = load_tune(path, song, variant, rate)?;
    let video = info.video;
    let clock = video.clock_hz();
    tune.machine.set_write_log(true);

    let target = (seconds * f64::from(rate)).round() as usize;
    let total_cycles = (target as u128 * u128::from(clock)).div_ceil(u128::from(rate)) as u64;
    let frame = u64::from(video.cycles_per_frame());
    let mut audio: Vec<f64> = Vec::with_capacity(target + 1);
    let mut writes = Vec::new();
    fn drain(tune: &mut Tune, audio: &mut Vec<f64>, writes: &mut Vec<SidWrite>) {
        audio.extend(mix_mono(&tune.machine.take_audio()));
        writes.extend(tune.machine.take_write_log());
    }

    let mut done = 0;
    while done < total_cycles {
        let n = frame.min(total_cycles - done);
        tune.run(n);
        done += n;
        drain(&mut tune, &mut audio, &mut writes);
    }
    // Rounding of cycles-per-sample can leave us a sample short.
    while audio.len() < target {
        tune.run(64);
        drain(&mut tune, &mut audio, &mut writes);
    }
    audio.truncate(target);

    let pcm=audio.iter().copied().map(sidv_core::output::pcm16).collect();
    Ok((TuneRender { audio:pcm, volts:audio, writes, events: tune.events().to_vec(), rate }, info))
}

/// The write log as CSV: a `cycle,sid,reg,value` header, one line per write.
pub fn writes_csv(writes: &[SidWrite]) -> String {
    let mut out = String::from("cycle,sid,reg,value\n");
    for w in writes {
        out.push_str(&format!("{},{},{},{}\n", w.cycle, w.sid, w.reg, w.value));
    }
    out
}

/// A tune's header as JSON (`sidv tune-info`).
#[derive(Serialize)]
pub struct TuneInfo {
    pub kind: &'static str,
    pub version: u16,
    pub name: String,
    pub author: String,
    pub released: String,
    pub load_address: u16,
    pub init_address: u16,
    pub play_address: u16,
    pub songs: u16,
    pub start_song: u16,
    pub speed: u32,
    pub flags: u16,
    pub start_page: u8,
    pub page_length: u8,
    pub sid_addresses: Vec<u16>,
    pub sid_models: Vec<String>,
    pub clock: String,
    pub data_len: usize,
}

/// Read the header of the tune at `path`.
pub fn tune_info(path: &Path) -> anyhow::Result<TuneInfo> {
    let f = SidFile::load(path).with_context(|| format!("{}: bad SID file", path.display()))?;
    Ok(TuneInfo {
        kind: if f.kind == SidKind::Rsid { "RSID" } else { "PSID" },
        version: f.version,
        name: f.name,
        author: f.author,
        released: f.released,
        load_address: f.load_address,
        init_address: f.init_address,
        play_address: f.play_address,
        songs: f.songs,
        start_song: f.start_song,
        speed: f.speed,
        flags: f.flags,
        start_page: f.start_page,
        page_length: f.page_length,
        sid_addresses: f.sid_addresses,
        sid_models: f.sid_models.iter().map(|m| format!("{m:?}")).collect(),
        clock: format!("{:?}", f.clock),
        data_len: f.data.len(),
    })
}

/// `tests/tunes/synthetic/<name>.sid`.
pub fn synthetic_tune_path(name: &str) -> PathBuf {
    repo_root().join("tests/tunes/synthetic").join(format!("{name}.sid"))
}

/// `tests/golden/tunes/<name>.writes.csv`.
pub fn tune_golden_path(name: &str) -> PathBuf {
    repo_root().join("tests/golden/tunes").join(format!("{name}.writes.csv"))
}

/// Render every synthetic tune for [`TUNE_GOLDEN_SECONDS`] and compare its write
/// log with the golden. With `write`, first (re)write the `.sid` files and the
/// goldens. Returns `(name, matches)` per tune.
pub fn golden_tunes(write: bool) -> anyhow::Result<Vec<(String, bool)>> {
    let mut results = Vec::new();
    for (name, bytes) in crate::synthetic::all() {
        let sid_path = synthetic_tune_path(name);
        let golden_path = tune_golden_path(name);
        if write {
            for p in [&sid_path, &golden_path] {
                std::fs::create_dir_all(p.parent().unwrap())?;
            }
            std::fs::write(&sid_path, &bytes).with_context(|| format!("writing {}", sid_path.display()))?;
        }
        let r = render_tune(&sid_path, None, TUNE_GOLDEN_SECONDS, None, GOLDEN_RATE)?;
        let csv = writes_csv(&r.writes);
        if write {
            std::fs::write(&golden_path, &csv).with_context(|| format!("writing {}", golden_path.display()))?;
        }
        let golden = std::fs::read_to_string(&golden_path)
            .with_context(|| format!("golden {name} missing ({})", golden_path.display()))?;
        results.push((name.to_string(), golden.replace("\r\n", "\n") == csv));
    }
    Ok(results)
}
