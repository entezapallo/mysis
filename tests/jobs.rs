//! E2E de jobs con `Rscript` real. Requiere `MYSIS_IT=1`.
//! `MYSIS_IT=1 cargo test --test jobs -- --nocapture`

use std::{
    path::Path,
    sync::mpsc,
    time::{Duration, Instant},
};

use mysis::core::jobs::{JobManager, JobStatus};

fn it_enabled() -> bool {
    std::env::var("MYSIS_IT").as_deref() == Ok("1")
}

#[test]
fn rscript_job_runs_and_reports_exit() {
    if !it_enabled() {
        eprintln!("skip: MYSIS_IT=1");
        return;
    }
    let dir = std::env::temp_dir().join(format!("mysis-jobs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("job.R");
    std::fs::write(&script, "cat('job-ok\\n')\nquit(status = 2)\n").unwrap();

    let (tx, rx) = mpsc::channel();
    let mut manager = JobManager::new();
    let id = manager
        .spawn_rscript(tx, &script, Path::new(&dir))
        .expect("lanzar Rscript (¿R instalado?)");

    let start = Instant::now();
    loop {
        while let Ok(ev) = rx.try_recv() {
            manager.apply(ev);
        }
        manager.poll();
        let done = manager
            .get(id)
            .map(|j| !j.status.running())
            .unwrap_or(true);
        if done || start.elapsed() > Duration::from_secs(30) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    let job = manager.get(id).expect("job presente");
    assert_eq!(job.status, JobStatus::Exited(2), "estado: {:?}", job.status);
    assert!(
        job.lines.iter().any(|l| l == "job-ok"),
        "salida: {:?}",
        job.lines
    );
    std::fs::remove_dir_all(&dir).ok();
}
