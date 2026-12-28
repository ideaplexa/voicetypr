//! Profile sync: carries the allow-listed writing profile between the devices of
//! one account. It runs only when asked, and only while signed in.
//! Records hold user text: nothing here logs them.

mod desktop;
mod engine;
mod mapper;
mod state;

#[cfg(test)]
mod tests;

pub(crate) use desktop::{forget_account, forget_device, sync_now};
pub use engine::SyncNowSummary;
