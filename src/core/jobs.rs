//! Jobs en background: corre un script R en un proceso `Rscript` aparte para
//! no bloquear Ark. La salida se lee en hilos y llega por canal al server.
//!
//! El `Child` queda en el `JobManager` (dueño: el `Session`), así `kill` y
//! `try_wait` funcionan sin hilos de espera. Los jobs sobreviven al detach y se
//! matan al apagar el server; no se persisten en `session.toml`.

use std::{
    collections::VecDeque,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
};

use anyhow::{Context, Result};

use crate::core::ansi::strip_ansi;

/// Tope de líneas guardadas por job (las viejas se descartan).
pub const MAX_LINES: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobStatus {
    Running,
    Exited(i32),
    Killed,
}

impl JobStatus {
    pub fn label(self) -> String {
        match self {
            JobStatus::Running => "running".into(),
            JobStatus::Exited(0) => "ok".into(),
            JobStatus::Exited(n) => format!("exit {n}"),
            JobStatus::Killed => "killed".into(),
        }
    }

    pub fn running(self) -> bool {
        matches!(self, JobStatus::Running)
    }
}

#[derive(Debug)]
pub struct Job {
    pub id: u32,
    pub name: String,
    pub script: PathBuf,
    pub status: JobStatus,
    pub lines: VecDeque<String>,
    /// Líneas descartadas por el tope.
    pub dropped: usize,
    child: Option<Child>,
}

impl Job {
    pub fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.status = JobStatus::Killed;
    }

    /// Revisa si el proceso terminó; devuelve true si cambió el estado.
    fn poll(&mut self) -> bool {
        if self.status != JobStatus::Running {
            return false;
        }
        let Some(child) = &mut self.child else {
            return false;
        };
        match child.try_wait() {
            Ok(Some(status)) => {
                self.status = JobStatus::Exited(status.code().unwrap_or(-1));
                self.child = None;
                true
            }
            Ok(None) => false,
            Err(_) => {
                self.status = JobStatus::Exited(-1);
                self.child = None;
                true
            }
        }
    }
}

#[derive(Debug)]
pub enum JobEvent {
    Line { id: u32, text: String },
}

#[derive(Default)]
pub struct JobManager {
    pub jobs: Vec<Job>,
    next_id: u32,
}

impl JobManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.jobs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }

    pub fn running(&self) -> usize {
        self.jobs.iter().filter(|j| j.status.running()).count()
    }

    pub fn get(&self, id: u32) -> Option<&Job> {
        self.jobs.iter().find(|j| j.id == id)
    }

    /// Lanza `Rscript --vanilla <script>` en `cwd`.
    pub fn spawn_rscript(&mut self, tx: mpsc::Sender<JobEvent>, script: &Path, cwd: &Path) -> Result<u32> {
        let program = std::env::var("MYSIS_RSCRIPT")
            .ok()
            .or_else(|| crate::core::config::Config::get().rscript.clone())
            .unwrap_or_else(|| "Rscript".into());
        self.spawn(tx, &program, &["--vanilla".into(), script.display().to_string()], script, cwd)
    }

    /// Lanza un programa arbitrario (usado por los tests y por `MYSIS_RSCRIPT`).
    pub fn spawn(
        &mut self,
        tx: mpsc::Sender<JobEvent>,
        program: &str,
        args: &[String],
        script: &Path,
        cwd: &Path,
    ) -> Result<u32> {
        let mut child = Command::new(program)
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("lanzar {program} {}", script.display()))?;
        let id = self.next_id;
        self.next_id += 1;
        if let Some(out) = child.stdout.take() {
            spawn_reader(out, id, tx.clone());
        }
        if let Some(err) = child.stderr.take() {
            spawn_reader(err, id, tx.clone());
        }
        let name = script
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("job")
            .to_string();
        self.jobs.push(Job {
            id,
            name,
            script: script.to_path_buf(),
            status: JobStatus::Running,
            lines: VecDeque::new(),
            dropped: 0,
            child: Some(child),
        });
        Ok(id)
    }

    /// Aplica un evento del canal de salida.
    pub fn apply(&mut self, ev: JobEvent) {
        let JobEvent::Line { id, text } = ev;
        let Some(job) = self.jobs.iter_mut().find(|j| j.id == id) else {
            return;
        };
        for line in strip_ansi(&text).lines() {
            if job.lines.len() >= MAX_LINES {
                job.lines.pop_front();
                job.dropped += 1;
            }
            job.lines.push_back(line.to_string());
        }
    }

    /// Actualiza estados con `try_wait`. Devuelve true si algo cambió.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        for job in &mut self.jobs {
            changed |= job.poll();
        }
        changed
    }

    pub fn kill(&mut self, id: u32) {
        if let Some(job) = self.jobs.iter_mut().find(|j| j.id == id) {
            job.kill();
        }
    }

    /// Borra los jobs terminados.
    pub fn clear_finished(&mut self) {
        self.jobs.retain(|j| j.status.running());
    }

    pub fn kill_all(&mut self) {
        for job in &mut self.jobs {
            job.kill();
        }
    }

    pub fn remove(&mut self, id: u32) {
        if let Some(pos) = self.jobs.iter().position(|j| j.id == id) {
            let mut job = self.jobs.remove(pos);
            job.kill();
        }
    }
}

fn spawn_reader<R: std::io::Read + Send + 'static>(reader: R, id: u32, tx: mpsc::Sender<JobEvent>) {
    thread::Builder::new()
        .name(format!("job-{id}-reader"))
        .spawn(move || {
            let mut reader = BufReader::new(reader);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => return,
                    Ok(_) => {
                        let text = line.trim_end_matches(['\r', '\n']).to_string();
                        if tx.send(JobEvent::Line { id, text }).is_err() {
                            return;
                        }
                    }
                }
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn drain(manager: &mut JobManager, rx: &mpsc::Receiver<JobEvent>, until: impl Fn(&JobManager) -> bool) {
        let start = Instant::now();
        loop {
            while let Ok(ev) = rx.try_recv() {
                manager.apply(ev);
            }
            manager.poll();
            if until(manager) || start.elapsed() > Duration::from_secs(5) {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn runs_a_process_and_collects_output() {
        let (tx, rx) = mpsc::channel();
        let mut manager = JobManager::new();
        let id = manager
            .spawn(
                tx,
                "sh",
                &["-c".into(), "printf 'hola\\nchau\\n'; exit 3".into()],
                Path::new("test.sh"),
                Path::new("/tmp"),
            )
            .unwrap();
        drain(&mut manager, &rx, |m| {
            m.get(id).map(|j| !j.status.running()).unwrap_or(false)
        });
        let job = manager.get(id).unwrap();
        assert_eq!(job.status, JobStatus::Exited(3));
        let text: Vec<&str> = job.lines.iter().map(String::as_str).collect();
        assert_eq!(text, vec!["hola", "chau"]);
    }

    #[test]
    fn caps_lines_and_counts_dropped() {
        let mut manager = JobManager::new();
        let (tx, _rx) = mpsc::channel();
        manager
            .spawn(
                tx,
                "sh",
                &["-c".into(), "sleep 0.2".into()],
                Path::new("cap.sh"),
                Path::new("/tmp"),
            )
            .unwrap();
        for i in 0..MAX_LINES + 10 {
            manager.apply(JobEvent::Line {
                id: 0,
                text: format!("línea {i}"),
            });
        }
        let job = manager.get(0).unwrap();
        assert_eq!(job.lines.len(), MAX_LINES);
        assert_eq!(job.dropped, 10);
        assert_eq!(job.lines.front().unwrap(), "línea 10");
        manager.kill(0);
    }

    #[test]
    fn kill_marks_job_and_clear_removes_it() {
        let (tx, _rx) = mpsc::channel();
        let mut manager = JobManager::new();
        let id = manager
            .spawn(
                tx,
                "sh",
                &["-c".into(), "sleep 5".into()],
                Path::new("kill.sh"),
                Path::new("/tmp"),
            )
            .unwrap();
        assert_eq!(manager.running(), 1);
        manager.kill(id);
        assert_eq!(manager.get(id).unwrap().status, JobStatus::Killed);
        manager.clear_finished();
        assert!(manager.is_empty());
    }

    #[test]
    fn strips_ansi_from_output() {
        let mut manager = JobManager::new();
        let (tx, _rx) = mpsc::channel();
        manager
            .spawn(
                tx,
                "sh",
                &["-c".into(), "sleep 0.2".into()],
                Path::new("ansi.sh"),
                Path::new("/tmp"),
            )
            .unwrap();
        manager.apply(JobEvent::Line {
            id: 0,
            text: "\x1b[31mrojo\x1b[0m normal".into(),
        });
        assert_eq!(manager.get(0).unwrap().lines[0], "rojo normal");
        manager.kill(0);
    }
}
