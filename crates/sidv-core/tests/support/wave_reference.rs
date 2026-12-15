//! Read pinned C++ register programs and expected digital traces.
use sidv_core::{ChipModel, Probe};
use std::path::PathBuf;

pub struct Trace {
    pub name: String,
    pub model: ChipModel,
    pub strong: bool,
    pub writes: Vec<(u64, u8, u8)>,
    pub rows: Vec<(u64, [u32; 7])>,
}

pub fn traces() -> Vec<Trace> {
    let root =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/waveform/traces");
    let mut files: Vec<_> = std::fs::read_dir(root)
        .unwrap()
        .map(|f| f.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "csv"))
        .collect();
    files.sort();
    assert_eq!(files.len(), 56, "missing pinned traces");
    files
        .into_iter()
        .map(|path| {
            let name = path.file_stem().unwrap().to_str().unwrap().to_owned();
            let source = std::fs::read_to_string(path.with_extension("sidw")).unwrap();
            let writes = source
                .lines()
                .filter(|line| line.starts_with('@'))
                .map(|line| {
                    let words: Vec<_> = line.split_whitespace().collect();
                    assert_eq!(words[1], "w");
                    (
                        words[0][1..].parse().unwrap(),
                        u8::from_str_radix(words[2], 16).unwrap(),
                        u8::from_str_radix(words[3], 16).unwrap(),
                    )
                })
                .collect();
            let rows = std::fs::read_to_string(path)
                .unwrap()
                .lines()
                .skip(1)
                .map(|line| {
                    let v: Vec<u32> = line.split(',').map(|v| v.parse().unwrap()).collect();
                    assert_eq!(v.len(), 8);
                    (u64::from(v[0]), [v[1], v[2], v[3], v[4], v[5], v[6], v[7]])
                })
                .collect();
            Trace {
                model: if name.ends_with("6581") {
                    ChipModel::Mos6581
                } else {
                    ChipModel::Mos8580
                },
                strong: name.starts_with("strong-ps"),
                name,
                writes,
                rows,
            }
        })
        .collect()
}

pub fn observed(probe: Probe, osc3: u8) -> [u32; 7] {
    [
        probe.voices[0].acc,
        probe.voices[1].acc,
        probe.voices[2].acc,
        u32::from(probe.voices[0].waveform_out),
        u32::from(probe.voices[1].waveform_out),
        u32::from(probe.voices[2].waveform_out),
        u32::from(osc3),
    ]
}
