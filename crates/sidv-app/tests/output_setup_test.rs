//! Real SVP encoding/import/load/save on a disposable drive image.

use sidv_app::library::Library;
use sidv_core::Board;
use sidv_fw::store::{PatchFile, encode};

#[test]
fn old_output_setups_migrate_with_notice_and_new_components_round_trip() {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "sidv-output-migration-{}-{stamp}",
        std::process::id()
    ));
    std::fs::create_dir(&dir).unwrap();
    let mut library = Library::open(&dir.join("drive.img")).unwrap();
    for (i, presence) in [None, Some(0.0), Some(1.0)].into_iter().enumerate() {
        let name = format!("OLD {i}");
        let mut file = PatchFile {
            chip_count: 1,
            ..PatchFile::default()
        };
        file.name[..name.len()].copy_from_slice(name.as_bytes());
        if let Some(value) = presence {
            file.chips[0].push(80, value);
        }
        if presence == Some(1.0) {
            file.chips[0].push(81, 600.0);
            file.chips[0].push(82, 0.0);
            file.chips[0].push(83, 0.0);
        }
        let mut bytes = vec![0; 65536];
        let len = encode(&file, &mut bytes).unwrap();
        let path = dir.join(format!("old-{i}.svp"));
        std::fs::write(&path, &bytes[..len]).unwrap();
        library.import(&path, "").unwrap();
        let (patch, chips) = library.load("", &name).unwrap();
        assert!(
            library.load_notice().is_some(),
            "all old stage revisions need a sound-change notice"
        );
        let expected = if presence == Some(1.0) {
            Board {
                load_ohms: 600.0,
                c_lp: 0.0,
                modulator: false,
                ..Board::STOCK
            }
        } else {
            Board::STOCK
        };
        assert_eq!(
            chips[0].board, expected,
            "old hardware components survive migration"
        );
        let mut edited = chips;
        edited[0].board.r_base = 8.2e3;
        edited[0].board.c_out = 22e-6;
        library.save("", "MIGRATED", &patch, &edited).unwrap();
        assert_eq!(library.load("", "MIGRATED").unwrap().1, edited);
        assert!(
            library.load_notice().is_none(),
            "a newly saved setup has the current stage revision"
        );
        assert!(library.load("", "DOES NOT EXIST").is_err());
        assert!(
            library.load_notice().is_none(),
            "a failed load clears stale notices"
        );
        library.delete("", "MIGRATED").unwrap();
    }
    drop(library);
    // Keep cleanup inside the exact directory created by this real file test.
    for item in std::fs::read_dir(&dir).unwrap() {
        std::fs::remove_file(item.unwrap().path()).unwrap();
    }
    std::fs::remove_dir(&dir).unwrap();
}
