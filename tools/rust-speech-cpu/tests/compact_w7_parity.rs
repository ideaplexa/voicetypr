//! Model-gated strict parity: every decoded step of the 100 router clips, for
//! each model and input, must hash to the committed reference in
//! `router100-step-hashes.txt`. Inputs and skips as in `common`. Run with
//! `--features test-fixtures`.
//!
//! The hash is SHA-256 over one line per clip in runtime-id order:
//! `[runtime_id,[tokens],[[frame,token,token_runner_up,duration,duration_runner_up,advanced_frames,forced_symbol_limit,token_margin_bits,duration_margin_bits],...]]\n`
//! with margins as their f32 bit patterns.
#![cfg(feature = "test-fixtures")]

mod common;

use common::{hex, model, router, PACKS, ROUTERS};
use rust_speech_cpu::test_fixtures::digest;

const HASHES: &str = include_str!("router100-step-hashes.txt");

fn pinned(model: &str, key: &str) -> &'static str {
    HASHES
        .lines()
        .filter(|line| !line.starts_with('#'))
        .find_map(|line| match line.split(' ').collect::<Vec<_>>()[..] {
            [m, k, hash] if m == model && k == key => Some(hash),
            _ => None,
        })
        .expect("pinned hash")
}

fn join<T: ToString>(values: impl IntoIterator<Item = T>) -> String {
    values
        .into_iter()
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

fn assert_router_steps_match_reference(index: usize) {
    let (name, variable, sha256) = PACKS[index];
    assert_eq!(pinned(name, "pack"), sha256);
    let Some(loaded) = model(name, variable, sha256) else {
        return;
    };
    for (input, router_variable, router_sha) in ROUTERS {
        let Some(router) = router(router_variable, router_sha) else {
            continue;
        };
        let mut canonical = String::new();
        for (id, row) in router.rows.iter().enumerate() {
            let output = loaded
                .transcribe_compact(&router.samples(row), &|| false)
                .unwrap();
            let steps = output.steps.iter().map(|s| {
                format!(
                    "[{}]",
                    join([
                        s.frame,
                        s.token,
                        s.token_runner_up,
                        s.duration,
                        s.duration_runner_up,
                        s.advanced_frames,
                        s.forced_symbol_limit,
                        s.token_margin.to_bits(),
                        s.duration_margin.to_bits(),
                    ])
                )
            });
            canonical += &format!("[{id},[{}],[{}]]\n", join(&output.tokens), join(steps));
        }
        let actual = hex(&digest(canonical.as_bytes()));
        eprintln!("{name} {input}: {actual}");
        assert_eq!(
            actual,
            pinned(name, input),
            "{name} {input} router-100 steps changed"
        );
    }
}

#[test]
#[ignore = "requires the V3 compact pack and the private router-100 corpus"]
fn own_v3_router_steps_match_reference() {
    assert_router_steps_match_reference(0);
}

#[test]
#[ignore = "requires the Ultra compact pack and the private router-100 corpus"]
fn own_ultra_router_steps_match_reference() {
    assert_router_steps_match_reference(1);
}
