//! A pre-ready event is a candidate, not proof that its UI is still live.
use crate::{recording::island::BlockedKind, RecordingState};
use serde_json::{json, Value};
use std::collections::HashSet;

type Event = (&'static str, Value);

pub(super) fn produces_ui(event: &str) -> bool {
    !matches!(
        event,
        "island-notice-clear"
            | "dictation-note-withdraw"
            | "kept-dictation-expired"
            | "paste-retire"
            | "take-queue"
    )
}

pub(super) fn release_nonvisual_replay(replay: &[Event], owned: &std::sync::atomic::AtomicBool) {
    if !replay.iter().any(|(event, _)| produces_ui(event)) {
        owned.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

pub(super) fn revalidate(
    queued: Vec<Event>,
    generation: u64,
    state: RecordingState,
    blocked: Option<BlockedKind>,
    recoveries: &[Value],
) -> Vec<Event> {
    let blocked = serde_json::to_value(blocked).unwrap();
    let mut seen = HashSet::new();
    let mut replay = Vec::new();
    // Last publication wins per card kind, or per opaque recovery id. Distinct
    // kept clips must not supersede each other's retry actions.
    for (event, mut payload) in queued.into_iter().rev() {
        let key = if matches!(event, "dictation-recovery" | "kept-dictation-expired") {
            payload["id"].as_str().unwrap_or_default().to_owned()
        } else if payload["kind"] == "mic_silent_live" {
            format!("mic_silent_live:{}", payload["generation"])
        } else if event == "dictation-held"
            || (event == "paste-outcome" && payload["generation"].as_u64() != Some(generation))
        {
            // Each queued take keeps its own result and its own Paste here card.
            format!("take:{}", payload["generation"])
        } else if event == "dictation-note" && payload["generation"].as_u64() != Some(generation) {
            // An older take's note is its own card, not one per kind across takes.
            format!("take:{}:{}", payload["generation"], payload["kind"])
        } else {
            payload["kind"].as_str().unwrap_or_default().to_owned()
        };
        let family = match event {
            "island-notice-clear" => "island-notice",
            "dictation-note-withdraw" => "dictation-note",
            "kept-dictation-expired" => "dictation-recovery",
            _ => event,
        };
        if !produces_ui(event) {
            // Removals must reach cards emitted in an earlier batch, including
            // older generations. They need no live lease or generation match.
        } else if event == "dictation-recovery" {
            // Compare all actionable metadata, not only the id: a failed retry
            // can republish the same clip with another generation/alternative.
            let Some(live) = recoveries.iter().find(|live| {
                live["id"].as_str().is_some()
                    && live.as_object().is_some_and(|fields| {
                        fields
                            .iter()
                            .filter(|(key, _)| {
                                !matches!(key.as_str(), "expires_in_ms" | "retry_ready")
                            })
                            .all(|(key, value)| payload.get(key) == Some(value))
                    })
            }) else {
                continue;
            };
            // An older take still in the queue keeps its own card.
            if live["kind"] == "mic_dropped_empty"
                && live["generation"]
                    .as_u64()
                    .is_none_or(|g| g != generation && !crate::recording::queue::speaks_for(g))
            {
                continue;
            }
            // Lease time and finalized readiness are derived live state, not
            // offer identity. Refresh both even when the queued offer was finishing.
            // Do not restart the original TTL when the renderer was slow to boot.
            payload = live.clone();
        } else {
            // A Paste here card lives exactly as long as its held text.
            if event == "dictation-held"
                && payload["generation"]
                    .as_u64()
                    .is_none_or(|held| crate::recording::queue::held_app(held).is_none())
            {
                continue;
            }
            if payload["generation"]
                .as_u64()
                .is_some_and(|queued_generation| {
                    queued_generation != generation
                    // An older take still in the queue keeps its own events, and a
                    // held take its Paste here card.
                    && !crate::recording::queue::speaks_for(queued_generation)
                    && !(event == "dictation-note" && payload["queued_take"] == true
                        && matches!(payload["kind"].as_str(), Some("disk_full" | "write_failed"))
                        && payload["captured_ms"] == 0)
                    && !(event == "dictation-held"
                        && crate::recording::queue::held_app(queued_generation).is_some())
                })
            {
                // A newer take owns the island, but a successful paste still
                // retires an older Copied card without showing its own result.
                if event == "paste-outcome" && payload["outcome"] == "pasted" {
                    replay.push(("paste-retire", json!({"generation": payload["generation"]})));
                }
                continue;
            }
            if event == "dictation-blocked" && payload["kind"] != blocked {
                continue;
            }
            if event == "dictation-note"
                && payload["kind"] == "mic_silent_live"
                && state != RecordingState::Recording
            {
                continue;
            }
            if event == "dictation-note"
                && payload["kind"] == "parakeet_preparing"
                && state != RecordingState::Transcribing
            {
                continue;
            }
        }
        // An older queued take's card says so: a renderer that missed the
        // queue's snapshot, or was recreated since, still keeps it as that take's.
        if matches!(event, "dictation-recovery" | "dictation-note")
            && payload["generation"]
                .as_u64()
                .is_some_and(|g| g != generation && crate::recording::queue::speaks_for(g))
        {
            payload["queued_take"] = true.into();
        }
        if seen.insert((family, key)) {
            replay.push((event, payload));
        }
    }
    replay.reverse();
    replay
}

#[cfg(test)]
mod tests;
