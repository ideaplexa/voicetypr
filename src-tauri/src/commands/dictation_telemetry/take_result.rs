/// Where the take's text ended up, from the delivery step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TakeResult {
    /// The paste shortcut was posted at the cursor. Whether the text became
    /// visible is not observable from the app; only a controlled harness proves it.
    PastePosted,
    DirectWrite,
    Unknown,
    /// Visible text at the intended cursor was confirmed by a controlled
    /// harness (a document this repo opens and reads back). Never set in
    /// production: the app cannot observe another app's text, so nothing here
    /// constructs it outside `confirm_delivered_for_harness`.
    #[cfg(test)]
    DeliveredConfirmed,
    /// Text existed but the take ended before it left the app (an aborted
    /// task): neither delivered nor provably lost.
    Incomplete,
    Copied,
    DeferredToClipboard,
    Held,
    HistoryOnly,
    KeptForRetry,
    NoSpeech,
    Cancelled,
    Lost,
    Command,
}

impl TakeResult {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::PastePosted => "paste_posted",
            Self::DirectWrite => "direct_write",
            Self::Unknown => "unknown",
            #[cfg(test)]
            Self::DeliveredConfirmed => "delivered_confirmed",
            Self::Incomplete => "incomplete",
            Self::Copied => "copied",
            Self::DeferredToClipboard => "deferred_to_clipboard",
            Self::Held => "held",
            Self::HistoryOnly => "history_only",
            Self::KeptForRetry => "kept_for_retry",
            Self::NoSpeech => "no_speech",
            Self::Cancelled => "cancelled",
            Self::Lost => "lost",
            Self::Command => "command",
        }
    }

    /// One take, one result, and every value is an observation. The ambiguous
    /// cases stay distinct on purpose:
    ///
    /// - `deferred_to_clipboard`: the text is on the clipboard, not at the cursor.
    /// - `paste_posted`: the shortcut was posted; visibility is unproven.
    /// - `delivered_confirmed`: a controlled harness read the text back.
    /// - `kept_for_retry`: no text, but the capture is indexed in the kept-take store and retryable.
    /// - `lost`: no text and no retryable recovery clip was stored (including when kept storage failed;
    ///   an unindexed temp fallback file is not user-recoverable in the app).
    /// - `incomplete`: the take ended before the text left the app.
    ///
    /// A paste shortcut never resolves to a delivered value: nothing in the app
    /// can see another window's text, so "delivered" is never inferred.
    pub(crate) fn resolve(
        outcome: crate::product_analytics::DictationOutcome,
        delivered: Option<Self>,
        kept: bool,
        kept_storage_failed: bool,
    ) -> Self {
        use crate::product_analytics::DictationOutcome;
        if let Some(result) = delivered {
            return result;
        }
        match outcome {
            DictationOutcome::Cancelled => Self::Cancelled,
            DictationOutcome::NoSpeech => Self::NoSpeech,
            DictationOutcome::Delivered => Self::Incomplete,
            DictationOutcome::Empty | DictationOutcome::Failed if kept && !kept_storage_failed => {
                Self::KeptForRetry
            }
            DictationOutcome::Empty | DictationOutcome::Failed => Self::Lost,
        }
    }
}
