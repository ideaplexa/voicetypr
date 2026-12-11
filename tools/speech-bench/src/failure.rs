//! Exit codes. Only the number is ever printed.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure(pub u32);

pub type Result<T> = std::result::Result<T, Failure>;

pub const ARGUMENTS: Failure = Failure(3001);
pub const MANIFEST: Failure = Failure(3002);
pub const REFERENCES: Failure = Failure(3003);
pub const AUDIO: Failure = Failure(3004);
pub const PCM_HASH: Failure = Failure(3005);
pub const OUTPUT: Failure = Failure(3006);
pub const BASELINE: Failure = Failure(3007);
pub const CALIBRATION: Failure = Failure(3008);
pub const ORT_LIB: Failure = Failure(3009);
pub const ORT_MODEL: Failure = Failure(3010);
pub const ORT_RUN: Failure = Failure(3011);
pub const OWN_MODEL: Failure = Failure(3012);
pub const OWN_UNSUPPORTED: Failure = Failure(3013);
pub const OWN_RUN: Failure = Failure(3014);
pub const STRICT_OWN: Failure = Failure(3015);
pub const STRICT_ORT: Failure = Failure(3016);
pub const ENVIRONMENT: Failure = Failure(3017);
pub const PANIC: Failure = Failure(3018);
pub const AFFINITY: Failure = Failure(3019);
pub const WORKERS: Failure = Failure(3020);
