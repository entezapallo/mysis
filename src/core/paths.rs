use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// Raiz del estado de Mysis: `~/.local/mysis` (o `$MYSIS_STATE_DIR`).
pub fn state_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("MYSIS_STATE_DIR") {
        return PathBuf::from(dir);
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".local").join("mysis");
    }
    PathBuf::from(".mysis")
}

/// Hash estable de una ruta canónica, corto para nombres de archivo.
pub fn session_hash(cwd: &Path) -> String {
    let mut hasher = Sha256::new();
    hasher.update(cwd.as_os_str().as_encoded_bytes());
    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    hex[..16].to_string()
}

#[derive(Clone, Debug)]
pub struct SessionPaths {
    pub hash: String,
    pub sessions: PathBuf,
    pub run: PathBuf,
    pub session_dir: PathBuf,
    pub socket: PathBuf,
}

impl SessionPaths {
    pub fn for_cwd(cwd: &Path) -> Self {
        let cwd = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
        let hash = session_hash(&cwd);
        let base = state_dir();
        let run = base.join("run");
        let sessions = base.join("sessions");
        let session_dir = sessions.join(&hash);
        let socket = run.join(format!("{hash}.sock"));
        Self {
            hash,
            sessions,
            run,
            session_dir,
            socket,
        }
    }

    pub fn ensure(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.run)?;
        std::fs::create_dir_all(&self.session_dir)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_is_stable_and_short() {
        let a = session_hash(Path::new("/tmp/proyecto"));
        let b = session_hash(Path::new("/tmp/proyecto"));
        let c = session_hash(Path::new("/tmp/otro"));
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(a.len(), 16);
    }
}
