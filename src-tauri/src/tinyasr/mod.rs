//! One desktop engine selection. A pack is chosen per request from the
//! installed languages, so changing packs never rewrites the user's model.
pub mod catalog;
pub(crate) mod detect;
pub mod engine;
pub(crate) mod live;
pub mod manager;
mod splitter;

#[cfg(test)]
mod tests {
    #[test]
    fn tinyasr_commands_are_registered() {
        let handler = include_str!("../lib.rs")
            .split_once("tauri::generate_handler![")
            .unwrap()
            .1;
        for command in [
            "tinyasr_packs",
            "change_tinyasr_pack",
            "cancel_tinyasr_download",
        ] {
            assert!(handler.contains(&format!("tinyasr::manager::{command},")));
        }
    }
}
