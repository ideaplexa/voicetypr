use std::collections::BTreeSet;

use super::catalog::todays_order;
use super::measurements::ULTRA;
use super::routing::{recommendation, route};
use super::test_support::{MAC, WINDOWS_CPU};
use super::types::Facts;

const V3: &str = "parakeet-tdt-0.6b-v3";

#[test]
fn retiring_models_are_skipped_for_recommendations_and_downloads() {
    let facts = Facts {
        machine: MAC,
        language: "en",
        spoken: &["en"],
        downloaded: &BTreeSet::new(),
        cloud_keys: &[],
        cloud_models: &[],
        cloud_allowed: false,
    };
    let routed = route(&facts);
    let rec = recommendation(&facts).unwrap();
    assert_eq!((rec.engine, rec.model), ("parakeet", ULTRA));
    for choice in routed.best.iter().chain(&routed.others) {
        assert!(
            !matches!(
                choice.model,
                V3 | "parakeet-unified-640ms"
                    | "nemotron-multilingual-1120ms"
                    | "base.en"
                    | "large-v3"
            ),
            "retiring model offered: {}",
            choice.model
        );
    }
    let mac = todays_order(MAC);
    for retiring in [
        V3,
        "parakeet-unified-640ms",
        "nemotron-multilingual-1120ms",
        "base.en",
        "large-v3",
    ] {
        assert!(
            mac.iter().all(|(_, model)| *model != retiring),
            "{retiring}"
        );
    }
    // Windows keeps Parakeet V3 and Base (English) active.
    let windows = todays_order(WINDOWS_CPU);
    assert!(windows.iter().any(|(_, model)| *model == V3));
    assert!(windows.iter().any(|(_, model)| *model == "base.en"));
}
