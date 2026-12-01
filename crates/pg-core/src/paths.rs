//! Locations of per-run files in the data directory. The data directory is
//! outside every repository, so nothing here is visible to coder sandboxes,
//! which mount only their worktree.

use std::path::{Path, PathBuf};

use crate::run::RunId;

#[derive(Debug, Clone)]
pub struct RunFiles {
    data_dir: PathBuf,
    run: RunId,
}

impl RunFiles {
    pub fn new(data_dir: &Path, run: RunId) -> Self {
        Self {
            data_dir: data_dir.to_owned(),
            run,
        }
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn run_dir(&self) -> PathBuf {
        self.data_dir.join("runs").join(self.run.to_string())
    }

    /// Copies of the uploaded documents, so a run can resume after the originals move.
    pub fn inputs_dir(&self) -> PathBuf {
        self.run_dir().join("inputs")
    }

    /// Model-output cache shared by all runs; keyed by input hashes.
    pub fn cache_dir(&self) -> PathBuf {
        self.data_dir.join("cache")
    }
}
