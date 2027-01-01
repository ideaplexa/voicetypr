use std::path::PathBuf;
use std::sync::Arc;

use tauri::{AppHandle, Manager};

use super::ParakeetManager;
use crate::parakeet::live_preview::PreviewEngine;
use crate::parakeet::onnx::download::{self, MODEL_ID};
use crate::parakeet::onnx::own_v3::WindowsPilot;
use crate::parakeet::onnx::slot::Output;

/// The live preview's way to the loaded ONNX model of one take.
#[derive(Clone)]
pub(crate) struct OnnxPreviewEngine {
    app: AppHandle,
    /// Folders the take's model may be loaded from; any other model is skipped.
    directories: Arc<[PathBuf]>,
}

impl PreviewEngine for OnnxPreviewEngine {
    fn decode(&mut self, samples: &[f32], stopped: &(dyn Fn() -> bool + Sync)) -> Option<Output> {
        let manager = self.app.try_state::<ParakeetManager>()?;
        manager.onnx.decode_preview(
            |loaded| self.directories.iter().any(|directory| directory == loaded),
            samples,
            stopped,
        )
    }
}

impl ParakeetManager {
    pub(crate) fn needs_recording_load(&self, model: &str) -> bool {
        self.preview_directories(model).is_some_and(|directories| {
            !directories.iter().any(|dir| self.onnx.is_loaded(dir))
                && crate::parakeet::preload::selected_parakeet_preload_candidate(
                    "parakeet",
                    model,
                    self.is_onnx_downloaded(model),
                )
                .is_some()
        })
    }

    /// `None` for a model the ONNX runtime does not decode. Loads nothing.
    pub(crate) fn preview_engine(
        &self,
        app: &AppHandle,
        model_name: &str,
    ) -> Option<OnnxPreviewEngine> {
        Some(OnnxPreviewEngine {
            app: app.clone(),
            directories: self.preview_directories(model_name)?.into(),
        })
    }

    fn preview_directories(&self, model_name: &str) -> Option<Vec<PathBuf>> {
        let root = self.onnx_root();
        let mut directories = vec![download::model(model_name)?.directory(&root)];
        if model_name == MODEL_ID {
            directories.extend(WindowsPilot::new(&root).directories().cloned());
        }
        Some(directories)
    }
}
