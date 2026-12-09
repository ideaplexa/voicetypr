# Guard fixture (VOIC-34 rounds 2 and 3)

Every (input, output) pair the fine-tuned LFM2.5-350M Polish model produced in
VOIC-34's rounds 2 and 3, 524 per round (`r2.jsonl`, `r3.jsonl`), and round 3
on 88 real long takes (`vox.jsonl`: 44 VoxPopuli recordings, CC0, decoded by
Parakeet V3 and Nemotron, with an `engine` column), each read by hand and judged
`same_meaning`, `changed_meaning` or `borderline` (counts either way).
`src-tauri/src/ai/guard_fixture_tests.rs` runs them through what the app does
with an output, with no model: no `changed_meaning` output may reach the user,
and the correct outputs it throws away are pinned by id.

| Field | Meaning |
| --- | --- |
| `set` | `golden` (the written golden cases), `mldev` (held-out pilot pairs from FLEURS, CC-BY-4.0), `extra` (long written dictations without punctuation, joined mldev rows, pins), `timing` (the 150-word timing dictation) |
| `id` | The case id |
| `input`, `output` | What the model received, and its answer before any guard |
| `verdict` | The hand verdict |
| `meaning_class` | For changed rows: `moved_boundary`, `lost_word`, `swapped_word`, `translation`, `regrouped_list`, `kept_retracted` or `repeated_text` |

Source: VT Cap drive, `handoffs/VOIC-34/guard-fixture` (README there has the
judging rules and the per-set totals).
