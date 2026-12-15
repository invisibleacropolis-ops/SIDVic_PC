use std::path::PathBuf;

use sidv_app::playlist::Playlist;

fn synthetic() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/tunes/synthetic")
}

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sidv-playlist-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn add_reads_headers_and_skips_non_sid_files() {
    let dir = tmp("add");
    std::fs::write(dir.join("notes.txt"), "hello").unwrap();
    std::fs::write(dir.join("broken.sid"), b"PSID").unwrap();
    let mut pl = Playlist::default();
    let added = pl.add_paths([synthetic().join("vbi.sid"), dir.join("notes.txt"), dir.join("broken.sid")]);
    assert_eq!(added, 1, "only the valid .sid is added");
    assert_eq!(pl.entries().len(), 1);
    let e = &pl.entries()[0];
    assert_eq!(e.songs, 2);
    assert_eq!(e.start_song, 1);
    assert!(e.path.ends_with("vbi.sid"));
    assert_eq!(pl.rejected().len(), 1, "broken.sid is reported, the .txt is ignored silently");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn add_folder_recurses_and_sorts() {
    let mut pl = Playlist::default();
    pl.add_paths([synthetic()]);
    let names: Vec<String> = pl.entries().iter().map(|e| e.path.file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!(names, ["cia.sid", "endless_play.sid", "jam_play.sid", "rsid.sid", "two_sid.sid", "vbi.sid"]);
}

#[test]
fn duplicates_are_not_added_twice() {
    let mut pl = Playlist::default();
    pl.add_paths([synthetic().join("vbi.sid")]);
    pl.add_paths([synthetic().join("vbi.sid")]);
    assert_eq!(pl.entries().len(), 1);
}

#[test]
fn m3u_round_trip() {
    let dir = tmp("m3u");
    let mut pl = Playlist::default();
    pl.add_paths([synthetic().join("cia.sid"), synthetic().join("vbi.sid")]);
    let file = dir.join("list.m3u");
    pl.save_m3u(&file).unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.starts_with("#EXTM3U"));
    let mut back = Playlist::default();
    back.load_m3u(&file).unwrap();
    assert_eq!(back.entries(), pl.entries());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn remove_and_neighbours() {
    let mut pl = Playlist::default();
    pl.add_paths([synthetic()]);
    assert_eq!(pl.next_index(Some(5)), None);
    assert_eq!(pl.next_index(Some(1)), Some(2));
    assert_eq!(pl.prev_index(Some(0)), None);
    assert_eq!(pl.prev_index(Some(3)), Some(2));
    assert_eq!(pl.next_index(None), Some(0));
    pl.remove(0);
    assert_eq!(pl.entries().len(), 5);
    pl.clear();
    assert!(pl.entries().is_empty());
}
