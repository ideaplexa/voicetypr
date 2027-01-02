use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Machine {
    MacAppleSilicon {
        high_memory: bool,
    },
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
            ("macos", "aarch64") => {
                static TOTAL_MEMORY: std::sync::LazyLock<u64> = std::sync::LazyLock::new(|| {
                    let mut system = sysinfo::System::new();
                    system.refresh_memory();
                    system.total_memory()
                });
                Self::apple_silicon(*TOTAL_MEMORY)
            }
            (_, "x86" | "x86_64") if !crate::whisper::cpu_supported() => Self::UnsupportedX86,
            ("macos", _) => Self::MacIntel,
            ("windows", "x86_64") => Self::WindowsX64 {
                gpu,
                parakeet_cpu: crate::onnx_runtime::require_cpu().is_ok(),
            },
            _ => Self::Other,
        }
    }

    pub(super) const fn apple_silicon(total_memory_bytes: u64) -> Self {
        Self::MacAppleSilicon {
            high_memory: total_memory_bytes >= 16 * 1024 * 1024 * 1024,
        }
    }

    /// Keep manual selection available even when 2B is too large to auto-select.
    pub(crate) fn allows_automatic_model(self, engine: &str, model: &str) -> bool {
        self.allows_automatic_engine(engine)
            && (!crate::parakeet::models::is_cohere_2b_model(model)
                || matches!(self, Self::MacAppleSilicon { high_memory: true }))
    }

    pub(crate) fn allows_automatic_engine(self, engine: &str) -> bool {
        match engine {
            "whisper" => self != Self::UnsupportedX86,
            "parakeet" => matches!(
                self,
                Self::MacAppleSilicon { .. }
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

/// A TinyASR recommendation: the pack to lead with and every pack the spoken
/// languages need.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TinyAsrDownload {
    pub choice: Choice,
    pub packs: Vec<&'static str>,
}

/// The router's recommendation for the user's spoken languages. TinyASR
/// recommendations carry every pack needed to cover them.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Recommendation {
    pub engine: &'static str,
    pub model: &'static str,
    pub reason: Reason,
    pub evidence: Evidence,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub packs: Vec<&'static str>,
}

impl Recommendation {
    pub(crate) fn from_choice(choice: Choice) -> Self {
        Self {
            engine: choice.engine,
            model: choice.model,
            reason: choice.reason,
            evidence: choice.evidence,
            packs: Vec::new(),
        }
    }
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
    pub(crate) tinyasr_download: Option<TinyAsrDownload>,
    /// The router's pick for the whole spoken profile.
    #[serde(skip)]
    pub(crate) recommendation: Option<Recommendation>,
}

impl Route {
    /// TinyASR packs needed for `choice`, when it is the route's TinyASR pick.
    pub(crate) fn packs_for(&self, choice: Choice) -> Vec<&'static str> {
        self.tinyasr_download
            .as_ref()
            .filter(|download| {
                download.choice.engine == choice.engine && download.choice.model == choice.model
            })
            .map(|download| download.packs.clone())
            .unwrap_or_default()
    }
}
