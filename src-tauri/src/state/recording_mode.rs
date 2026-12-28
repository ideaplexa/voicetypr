#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RecordingMode {
    #[default]
    Toggle,
    PushToTalk,
    Hybrid,
}

impl RecordingMode {
    pub(crate) fn from_setting(value: &str) -> Self {
        match value {
            "push_to_talk" => Self::PushToTalk,
            "hybrid" => Self::Hybrid,
            _ => Self::Toggle,
        }
    }

    pub(crate) fn primary_mode(self) -> &'static str {
        match self {
            Self::PushToTalk => "hold",
            Self::Hybrid => "hybrid",
            Self::Toggle => "toggle",
        }
    }
}
