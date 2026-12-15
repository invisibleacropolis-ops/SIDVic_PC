use sidv_cli::golden::repo_root;
use sidv_cli::script::parse;
use sidv_cli::trace::{HEADER, trace, writes_path};

#[test]
fn trace_wave_saw() {
    let src = std::fs::read_to_string(repo_root().join("tests/scripts/wave_saw.sidw")).unwrap();
    let script = parse(&src).unwrap();
    let dir = std::env::temp_dir().join(format!("sidv-trace-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("saw.csv");
    trace(&script, 100, &out).unwrap();

    let text = std::fs::read_to_string(&out).unwrap();
    let mut lines = text.lines();
    let header = lines.next().unwrap();
    assert_eq!(header, HEADER);
    let cols: Vec<&str> = header.split(',').collect();
    assert_eq!(cols[0], "cycle");
    let supply_status = cols.iter().position(|c| *c == "supply_status").unwrap();
    let requested = cols
        .iter()
        .position(|c| *c == "supply_requested_v")
        .unwrap();
    let applied = cols.iter().position(|c| *c == "supply_applied_v").unwrap();
    let evidence = cols.iter().position(|c| *c == "supply_evidence").unwrap();
    for row in text.lines().skip(1) {
        let fields: Vec<_> = row.split(',').collect();
        assert!(fields[requested].parse::<f64>().unwrap().is_finite());
        if script.variant.filter == sidv_cli::script::FilterChoice::Ekv {
            assert_eq!(fields[supply_status], "0");
            assert!(fields[applied].parse::<f64>().unwrap().is_finite());
            assert_eq!(fields[evidence], "stock_model");
        } else {
            assert_eq!(fields[supply_status], "2");
            assert!(fields[applied].is_empty());
            assert_eq!(fields[evidence], "unavailable");
        }
    }
    for name in ["board_base_v", "board_coupling_v", "board_jack_v"] {
        let column = cols.iter().position(|c| *c == name).unwrap();
        for line in text.lines().skip(1) {
            assert!(
                line.split(',')
                    .nth(column)
                    .unwrap()
                    .parse::<f64>()
                    .unwrap()
                    .is_finite()
            );
        }
    }
    let acc_col = cols.iter().position(|c| *c == "v1_acc").unwrap();
    let rows: Vec<Vec<u64>> = lines
        .map(|l| {
            l.split(',')
                .map(|f| f.parse::<u64>().unwrap_or(u64::MAX))
                .collect()
        })
        .collect();
    assert_eq!(rows.len() as u64, script.total_cycles() / 100 + 1);
    assert_eq!(rows[1][0], 100);
    for w in rows.windows(2) {
        let step = (w[1][acc_col] + (1 << 24) - w[0][acc_col]) % (1 << 24);
        assert_eq!(step, 100 * 0x1cd6, "acc step at cycle {}", w[1][0]);
    }

    let writes = std::fs::read_to_string(writes_path(&out)).unwrap();
    let wl: Vec<&str> = writes.lines().collect();
    assert_eq!(wl[0], "cycle,reg,value");
    assert_eq!(wl.len(), script.writes.len() + 1);
    assert_eq!(wl.last().unwrap(), &"788198,04,20");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn writes_path_sits_next_to_trace() {
    assert_eq!(
        writes_path(std::path::Path::new("out/t.csv")),
        std::path::Path::new("out/t.writes.csv")
    );
}
