use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Machine {
    MacAppleSilicon,
    MacIntel,
    WindowsX64 {
        gpu: Gpu,
        parakeet_cpu: bool,
    },
    /// Missing ggml's baseline AVX/AVX2/FMA/F16C. The Windows ORT
    /// requirements are a strict superset, even when a GPU is available.
    UnsupportedX86,
    Other,
}

impl Machine {
    pub(crate) fn for_host(os: &str, arch: &str, gpu: Gpu) -> Self {
        match (os, arch) {
            ("macos", "aarch64") => Self::MacAppleSilicon,
            (_, "x86" | "x86_64") if !crate::whisper::cpu_supported() => Self::UnsupportedX86,
            ("macos", _) => Self::MacIntel,
            ("windows", "x86_64") => Self::WindowsX64 {
                gpu,
                parakeet_cpu: crate::onnx_runtime::require_cpu().is_ok(),
            },
            _ => Self::Other,
        }
    }

    pub(crate) fn allows_automatic_engine(self, engine: &str) -> bool {
        match engine {
            "whisper" => self != Self::UnsupportedX86,
            "parakeet" => matches!(
                self,
                Self::MacAppleSilicon
                    | Self::WindowsX64 {
                        parakeet_cpu: true,
                        ..
                    }
            ),
            _ => true,
        }
    }
}

/// Whether Whisper runs on a graphics card: `Usable` only once the GPU sidecar
/// has run on this PC and acceleration is not set to CPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gpu {
    Usable,
    None,
}

pub struct Facts<'a> {
    pub machine: Machine,
    /// The dictation language, an ISO code such as "de".
    pub language: &'a str,
    /// Every language the user speaks, including `language`.
    pub spoken: &'a [&'a str],
    /// Local model ids whose files are verified.
    pub downloaded: &'a BTreeSet<String>,
    /// Cloud providers with a saved key, by id ("soniox", "deepgram", ...).
    pub cloud_keys: &'a [&'a str],
    /// Concrete cloud model ids keyed by provider id, for coverage checks that
    /// differ by model (for example Deepgram Nova 2 versus Nova 3).
    pub cloud_models: &'a [(&'a str, &'a str)],
    /// The user allows audio to leave the machine.
    pub cloud_allowed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Clearly more accurate on real speech in this language.
    MostAccurate,
    /// As accurate as the alternatives here, and faster.
    AsAccurateAndFaster,
    /// The only local engine that speaks this language fast enough.
    OnlyOption,
    /// Not measured yet: the choice the app makes today.
    TodaysChoice,
    /// A more accurate engine here is known to drop stretches of long dictations.
    KeepsLongDictations,
    /// A more accurate model here can't do the other languages you speak.
    CoversAllYourLanguages,
    /// More accurate on short takes, but known to drop stretches of long ones.
    MoreAccurateOnShortTakes,
    /// Usable now without a download.
    AlreadyDownloaded,
    /// Slower than real time on this PC: listed, never chosen.
    TooSlowHere,
    /// Does not meet the accuracy threshold for recommending it in this language.
    NotRecommendedForAccuracy,
    /// Listed for the user to pick.
    Alternative,
}

impl Reason {
    pub(in crate::recognition) fn allows_automatic_choice(self) -> bool {
        !matches!(self, Self::TooSlowHere | Self::NotRecommendedForAccuracy)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", content = "source", rename_all = "snake_case")]
pub enum Evidence {
    /// A real-speech measurement on this machine class, named by its report.
    Measured(&'static str),
    OnlyOption,
    Unproven,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Choice {
    pub engine: &'static str,
    pub model: &'static str,
    pub reason: Reason,
    pub evidence: Evidence,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Route {
    /// What to run with everything downloaded; `None` when nothing speaks the language.
    pub best: Option<Choice>,
    /// What to run now without a download, if anything can.
    pub ready: Option<Choice>,
    /// Everything else that speaks the language, in order.
    pub others: Vec<Choice>,
    /// Keep the spoken-language intersection for deferred download offers.
    #[serde(skip)]
    pub(crate) tinyasr_download: Option<Choice>,
}
