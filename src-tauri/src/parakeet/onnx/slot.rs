//! Serialized model ownership shared by the Windows adapter and platform-neutral tests.
mod lifecycle;
#[cfg(test)]
mod tests;
mod transcription;
mod types;

pub use types::{Admitted, Model, Output, Slot, Word};

#[cfg(test)]
use super::own_v3::BiasList;
#[cfg(test)]
use std::path::Path;
#[cfg(test)]
use std::sync::atomic::AtomicBool;
#[cfg(test)]
use std::sync::{Arc, Mutex};
#[cfg(test)]
use tokio::sync::Mutex as AsyncMutex;
