use std::path::{Path, PathBuf};

use crate::parakeet::models::{ParakeetModelDefinition, ParakeetModelKind};

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
pub(super) fn fluid_audio_model_dir(home: &Path, definition: &ParakeetModelDefinition) -> PathBuf {
    home.join("Library/Application Support/FluidAudio/Models")
        .join(definition.cache_subdir)
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
pub(super) fn model_files_complete(model_dir: &Path, definition: &ParakeetModelDefinition) -> bool {
    let complete = |name: &str| {
        let path = model_dir.join(name);
        let needs_metadata = match definition.kind {
            ParakeetModelKind::CohereTranscribe2Nano8bit
            | ParakeetModelKind::CohereTranscribe2NanoFull => true,
            ParakeetModelKind::TdtUltra => name == "Preprocessor.mlmodelc",
            _ => return path.exists(),
        };
        let nonempty = |path: &Path| path.metadata().is_ok_and(|m| m.is_file() && m.len() > 0);
        if !name.ends_with(".mlmodelc") {
            return nonempty(&path);
        }
        [
            "analytics/coremldata.bin",
            "coremldata.bin",
            "model.mil",
            "weights/weight.bin",
        ]
        .iter()
        .all(|asset| nonempty(&path.join(asset)))
            && (!needs_metadata || nonempty(&path.join("metadata.json")))
    };
    definition
        .files
        .iter()
        .all(|file| complete(file.filename) || file.alternate.is_some_and(complete))
}
