use std::time::Instant;

use csvx_engine::EngineHandle;

fn main() {
    let path = std::env::args()
        .nth(1)
        .expect("usage: import_bench <file.csv>");

    let engine = EngineHandle::open_in_memory().expect("engine");
    let events = engine.events();
    let collector = std::thread::spawn(move || {
        let mut last = -10.0;
        while let Ok(event) = events.recv_blocking() {
            if event.phase != "import" {
                continue;
            }
            if let Some(pct) = event.pct {
                if pct >= last + 10.0 || pct >= 100.0 {
                    println!(
                        "progress {pct:5.1}%  {} / {} rows",
                        event.rows, event.total
                    );
                    last = pct;
                }
                if pct >= 100.0 {
                    break;
                }
            }
        }
    });

    let inspect_start = Instant::now();
    let inspection = pollster::block_on(engine.inspect(&path)).expect("inspect");
    println!(
        "inspect: {} columns, {} preview rows, {:?}",
        inspection.spec.columns.len(),
        inspection.preview.len(),
        inspect_start.elapsed()
    );

    let import_start = Instant::now();
    let info = pollster::block_on(engine.import(inspection.spec, "ds_bench".into()))
        .expect("import");
    println!(
        "import: {} rows in {:?} ({:.1} MB/s)",
        info.rows,
        import_start.elapsed(),
        std::fs::metadata(&path)
            .map(|meta| meta.len() as f64 / 1_000_000.0)
            .unwrap_or(0.0)
            / import_start.elapsed().as_secs_f64()
    );
    let _ = collector.join();
}
