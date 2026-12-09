use std::io::{BufWriter, Write};

fn main() {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("gen") => {
            let mut rows = 1_000_000usize;
            let mut cols = 20usize;
            let mut out = "tests/fixtures/generated.csv".to_string();
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--rows" => rows = args.next().and_then(|v| v.parse().ok()).unwrap_or(rows),
                    "--cols" => cols = args.next().and_then(|v| v.parse().ok()).unwrap_or(cols),
                    "--out" => out = args.next().unwrap_or(out),
                    other => panic!("unknown argument: {other}"),
                }
            }
            generate(rows, cols, &out);
        }
        None | Some("help") => {
            println!("usage: xtask gen [--rows N] [--cols N] [--out PATH]");
        }
        Some(other) => panic!("unknown command: {other}"),
    }
}

fn generate(rows: usize, cols: usize, out: &str) {
    let file = std::fs::File::create(out).expect("create output");
    let mut writer = BufWriter::with_capacity(1 << 20, file);

    write!(writer, "id").unwrap();
    for col in 0..cols.saturating_sub(1) {
        write!(writer, ",metric_{col}").unwrap();
    }
    writeln!(writer).unwrap();

    for row in 0..rows {
        write!(writer, "{row}").unwrap();
        for col in 0..cols.saturating_sub(1) {
            let value = (row as u64 * 31 + col as u64 * 17) % 10_000;
            if col % 5 == 0 {
                write!(writer, ",{value}").unwrap();
            } else {
                write!(writer, ",group_{}", value % 97).unwrap();
            }
        }
        writeln!(writer).unwrap();
    }
    writer.flush().unwrap();
    println!("wrote {rows} rows x {cols} columns to {out}");
}
