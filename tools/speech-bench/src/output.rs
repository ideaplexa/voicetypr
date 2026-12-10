//! Private, append-only rows file closed by a footer over all earlier bytes.

use crate::{
    corpus::hex,
    failure::{Result, OUTPUT},
};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{BufWriter, Write},
    path::Path,
};

pub struct Rows {
    writer: BufWriter<File>,
    hasher: Sha256,
    lines: u64,
}

/// Creates a new owner-only file; never replaces an existing one.
#[cfg(unix)]
pub fn create(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
pub fn create(path: &Path) -> std::io::Result<File> {
    File::options().write(true).create_new(true).open(path)
}

impl Rows {
    pub fn create(path: &Path) -> Result<Self> {
        Ok(Self {
            writer: BufWriter::new(create(path).map_err(|_| OUTPUT)?),
            hasher: Sha256::new(),
            lines: 0,
        })
    }

    pub fn write(&mut self, row: &serde_json::Value) -> Result<()> {
        let mut line = serde_json::to_vec(row).map_err(|_| OUTPUT)?;
        line.push(b'\n');
        self.hasher.update(&line);
        self.lines += 1;
        self.writer.write_all(&line).map_err(|_| OUTPUT)?;
        self.writer.flush().map_err(|_| OUTPUT)
    }

    /// Writes the footer and syncs. Without it the scorer rejects the file.
    pub fn finish(mut self, pairs: u64) -> Result<()> {
        let footer = serde_json::json!({
            "kind": "end",
            "pairs": pairs,
            "lines_before": self.lines,
            "sha256_before": hex(&self.hasher.clone().finalize()),
        });
        self.write(&footer)?;
        self.writer
            .into_inner()
            .map_err(|_| OUTPUT)?
            .sync_all()
            .map_err(|_| OUTPUT)
    }
}
