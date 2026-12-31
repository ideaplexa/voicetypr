//! Account sync runs on demand while signed in. LAN sync uses the same profile
//! mapper with a separate, password-authenticated desktop replica.
//! Records hold user text: nothing here logs them.

mod desktop;
mod engine;
pub(crate) mod lan;
mod mapper;
mod state;

#[cfg(test)]
mod regression_tests;
#[cfg(test)]
mod tests;

pub(crate) use desktop::{account_signed_in, forget_account, reset, sync_now};
pub use engine::SyncNowSummary;
