//! The player's playlist: SID files with their header info, saved as M3U.

use std::path::{Path, PathBuf};

use sidv_c64::SidFile;

/// One playlist entry (header read once when added).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub author: String,
    pub released: String,
    pub songs: u16,
    pub start_song: u16,
    /// Number of SID chips the tune uses.
    pub sids: usize,
}

impl Entry {
    /// Read the header of `path`.
    pub fn read(path: &Path) -> Result<Self, String> {
        let f = SidFile::load(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Self {
            path: path.to_path_buf(),
            name: f.name,
            author: f.author,
            released: f.released,
            songs: f.songs,
            start_song: f.start_song,
            sids: f.sid_addresses.len(),
        })
    }

    /// Title to show: the tune name, or the file name when the header has none.
    pub fn title(&self) -> String {
        if self.name.trim().is_empty() {
            self.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
        } else {
            self.name.clone()
        }
    }
}

fn is_sid(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("sid"))
}

/// Every `.sid` file under `dir`, recursively, sorted by path.
fn sid_files_in(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut paths: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    for p in paths {
        if p.is_dir() {
            sid_files_in(&p, out);
        } else if is_sid(&p) {
            out.push(p);
        }
    }
}

/// An ordered list of SID files.
#[derive(Clone, Debug, Default)]
pub struct Playlist {
    entries: Vec<Entry>,
    rejected: Vec<String>,
}

impl Playlist {
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Files that looked like SID files but failed to parse, with the reason.
    pub fn rejected(&self) -> &[String] {
        &self.rejected
    }

    /// Add files and folders (folders recursively, sorted). Non-`.sid` files are
    /// skipped, broken `.sid` files go to [`Playlist::rejected`], duplicates are
    /// ignored. Returns how many entries were added.
    pub fn add_paths(&mut self, paths: impl IntoIterator<Item = PathBuf>) -> usize {
        let mut files = Vec::new();
        for p in paths {
            if p.is_dir() {
                sid_files_in(&p, &mut files);
            } else if is_sid(&p) {
                files.push(p);
            }
        }
        let mut added = 0;
        for f in files {
            if self.entries.iter().any(|e| e.path == f) {
                continue;
            }
            match Entry::read(&f) {
                Ok(e) => {
                    self.entries.push(e);
                    added += 1;
                }
                Err(msg) => self.rejected.push(msg),
            }
        }
        added
    }

    pub fn remove(&mut self, index: usize) {
        if index < self.entries.len() {
            self.entries.remove(index);
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.rejected.clear();
    }

    /// The entry after `current` (the first one when nothing is current).
    pub fn next_index(&self, current: Option<usize>) -> Option<usize> {
        let next = current.map_or(0, |i| i + 1);
        (next < self.entries.len()).then_some(next)
    }

    /// The entry before `current`.
    pub fn prev_index(&self, current: Option<usize>) -> Option<usize> {
        current.and_then(|i| i.checked_sub(1)).filter(|&i| i < self.entries.len())
    }

    /// Write an extended M3U file (one absolute path per entry).
    pub fn save_m3u(&self, path: &Path) -> std::io::Result<()> {
        let mut text = String::from("#EXTM3U\n");
        for e in &self.entries {
            text.push_str(&format!("#EXTINF:-1,{} - {}\n{}\n", e.author, e.title(), e.path.display()));
        }
        std::fs::write(path, text)
    }

    /// Append the entries of an M3U file (relative paths resolve against its folder).
    pub fn load_m3u(&mut self, path: &Path) -> std::io::Result<usize> {
        let text = std::fs::read_to_string(path)?;
        let base = path.parent().unwrap_or(Path::new("."));
        let files: Vec<PathBuf> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(|l| {
                let p = PathBuf::from(l);
                if p.is_absolute() { p } else { base.join(p) }
            })
            .collect();
        Ok(self.add_paths(files))
    }
}
