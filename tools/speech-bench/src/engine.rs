//! The seam both arms implement. One call transcribes one incumbent chunk.

use crate::failure::Result;

pub struct ChunkOutput {
    /// Kept in memory only for scoring; never written.
    pub text: String,
    /// Canonical bytes of everything the run must reproduce exactly.
    pub strict: Vec<u8>,
    /// Frontend, encoder and decoder nanoseconds where the engine reports them.
    pub stage_ns: [u64; 3],
}

pub trait Engine {
    fn chunk(&mut self, samples: &[f32]) -> Result<ChunkOutput>;
}

/// An own engine with its audit labels. Labels must not contain paths.
pub struct Own {
    pub engine: Box<dyn Engine>,
    pub identity: serde_json::Value,
    /// Compute threads the engine actually runs, as the engine reports them.
    pub workers: u32,
}

/// Every own-arm decoder step, as nine u32 fields with margins as F32 bits.
pub type StepBits = [u32; 9];

/// Strict bytes for an own engine: tokens, every step field, then text.
pub fn own_strict(
    tokens: &[u32],
    steps: impl ExactSizeIterator<Item = StepBits>,
    text: &str,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + tokens.len() * 4 + steps.len() * 36 + text.len());
    out.extend_from_slice(b"own-v1\0");
    out.extend_from_slice(&(tokens.len() as u64).to_le_bytes());
    for t in tokens {
        out.extend_from_slice(&t.to_le_bytes());
    }
    out.extend_from_slice(&(steps.len() as u64).to_le_bytes());
    for step in steps {
        for field in step {
            out.extend_from_slice(&field.to_le_bytes());
        }
    }
    out.extend_from_slice(&(text.len() as u64).to_le_bytes());
    out.extend_from_slice(text.as_bytes());
    out
}
