use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureError {
    SpillRequired { samples: usize },
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SpillRequired { samples } => {
                write!(f, "capture of {samples} samples requires file storage")
            }
        }
    }
}

impl std::error::Error for CaptureError {}
