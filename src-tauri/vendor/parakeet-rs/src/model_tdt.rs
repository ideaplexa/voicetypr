use crate::error::{Error, Result};
use crate::execution::ModelConfig as ExecutionConfig;
use ndarray::{Array1, Array2, Array3};
use ort::session::{RunOptions, Session};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// TDT model configs
#[derive(Debug, Clone)]
pub struct TDTModelConfig {
    pub vocab_size: usize,
}

impl TDTModelConfig {
    /// Create config with specified vocab size
    pub fn new(vocab_size: usize) -> Self {
        Self { vocab_size }
    }
}

pub struct ParakeetTDTModel {
    encoder: Session,
    decoder_joint: Session,
    config: TDTModelConfig,
    // Voicetypr: every run goes through these options, so another thread can
    // terminate a run in progress.
    run_options: Arc<RunOptions>,
    pub(crate) long_encoder_options: Option<Arc<RunOptions>>,
    pub(crate) bias: Option<crate::tdt_bias::Bias>,
}

impl ParakeetTDTModel {
    /// Load a TDT model, running the encoder and the decoder/joint under separate execution
    /// configurations.
    ///
    /// # Arguments
    /// * `model_dir` - Directory containing encoder and decoder_joint ONNX files
    /// * `exec_config` - Execution configuration for the encoder session
    /// * `joint_config` - Execution configuration for the decoder/joint session
    /// * `vocab_size` - Vocabulary size (number of tokens including blank)
    pub fn from_pretrained_with_configs<P: AsRef<Path>>(
        model_dir: P,
        exec_config: ExecutionConfig,
        joint_config: ExecutionConfig,
        vocab_size: usize,
    ) -> Result<Self> {
        let model_dir = model_dir.as_ref();

        // Find encoder and decoder_joint files
        let encoder_path = Self::find_encoder(model_dir)?;
        let decoder_joint_path = Self::find_decoder_joint(model_dir)?;

        let config = TDTModelConfig::new(vocab_size);

        let encoder = exec_config.build_session(&encoder_path)?;
        let decoder_joint = joint_config.build_session(&decoder_joint_path)?;

        Ok(Self {
            encoder,
            decoder_joint,
            config,
            run_options: Arc::new(RunOptions::new()?),
            long_encoder_options: None,
            bias: None,
        })
    }

    /// Voicetypr: the options every run of this model uses. `terminate()` from
    /// another thread stops the current run with an error; call `unterminate()`
    /// before the next run.
    pub fn run_options(&self) -> Arc<RunOptions> {
        Arc::clone(&self.run_options)
    }
    //file names simply from: https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx/tree/main
    fn find_encoder(dir: &Path) -> Result<PathBuf> {
        let candidates = [
            "encoder-model.onnx",
            "encoder.onnx",
            "encoder-model.int8.onnx",
        ];
        for candidate in &candidates {
            let path = dir.join(candidate);
            if path.exists() {
                return Ok(path);
            }
        }
        // fallback
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if let Some(name) = path.file_name().and_then(|s| s.to_str())
                    && name.starts_with("encoder")
                    && name.ends_with(".onnx")
                {
                    return Ok(path);
                }
            }
        }
        Err(Error::Config(format!(
            "No encoder model found in {}",
            dir.display()
        )))
    }

    fn find_decoder_joint(dir: &Path) -> Result<PathBuf> {
        let candidates = [
            "decoder_joint-model.onnx",
            "decoder_joint-model.int8.onnx",
            "decoder_joint.onnx",
            "decoder-model.onnx",
        ];
        for candidate in &candidates {
            let path = dir.join(candidate);
            if path.exists() {
                return Ok(path);
            }
        }
        Err(Error::Config(format!(
            "No decoder_joint model found in {}",
            dir.display()
        )))
    }

    /// Run greedy decoding - returns (token_ids, frame_indices, durations)
    pub fn forward(
        &mut self,
        features: Array2<f32>,
    ) -> Result<(Vec<usize>, Vec<usize>, Vec<usize>)> {
        // Run encoder
        let (encoder_out, encoder_len) = self.run_encoder(&features)?;

        // Run greedy decoding with decoder_joint
        let (tokens, frame_indices, durations) = self.greedy_decode(&encoder_out, encoder_len)?;

        Ok((tokens, frame_indices, durations))
    }

    fn run_encoder(&mut self, features: &Array2<f32>) -> Result<(Array3<f32>, i64)> {
        let batch_size = 1;
        let time_steps = features.shape()[0];
        let feature_size = features.shape()[1];

        // TDT encoder expects (batch, features, time) not (batch, time, features)
        let input = features
            .t()
            .to_shape((batch_size, feature_size, time_steps))
            .map_err(|e| Error::Model(format!("Failed to reshape encoder input: {e}")))?
            .to_owned();

        let input_length = Array1::from_vec(vec![time_steps as i64]);

        let input_value = ort::value::Value::from_array(input)?;
        let length_value = ort::value::Value::from_array(input_length)?;

        let outputs = self.encoder.run_with_options(
            ort::inputs!(
                "audio_signal" => input_value,
                "length" => length_value
            ),
            if time_steps >= 1500 {
                self.long_encoder_options
                    .as_ref()
                    .unwrap_or(&self.run_options)
            } else {
                &self.run_options
            },
        )?;

        // TDT encoder outputs [batch, encoder_dim, time] directly
        let encoder_array =
            crate::tensor_utils::extract_3d_f32(&outputs["outputs"], "encoder output")?;
        let encoded_len = crate::tensor_utils::extract_scalar_i64(
            &outputs["encoded_lengths"],
            "encoder lengths",
        )?;

        Ok((encoder_array, encoded_len))
    }

    fn greedy_decode(
        &mut self,
        encoder_out: &Array3<f32>,
        encoder_len: i64,
    ) -> Result<(Vec<usize>, Vec<usize>, Vec<usize>)> {
        use crate::tdt_bias::{Step, Walk};
        use ort::value::TensorRef;

        let dim = encoder_out.shape()[1];
        let frames = valid_frames(encoder_len, encoder_out.shape()[2])?;
        let size = self.config.vocab_size;
        let blank = size
            .checked_sub(1)
            .ok_or_else(|| Error::Model("Empty vocabulary".into()))?;
        let mut walk = Walk::new(blank, self.bias.as_ref());
        let mut frame = vec![0f32; dim];
        let length = ort::value::Tensor::from_array(([1], vec![1i32]))?;
        while let Some(index) = walk.next(frames) {
            let path = walk.path(index);
            for (dst, src) in
                frame
                    .iter_mut()
                    .zip(encoder_out.slice(ndarray::s![0, .., path.frame]))
            {
                *dst = *src;
            }
            let target = [path.last];
            let outputs = self.decoder_joint.run_with_options(
                ort::inputs!(
                    "encoder_outputs" => TensorRef::from_array_view(([1,dim,1],&frame[..]))?,
                    "targets" => TensorRef::from_array_view(([1,1],&target[..]))?,
                    "target_length" => &length,
                    "input_states_1" => TensorRef::from_array_view(([2,1,640],&path.h[..]))?,
                    "input_states_2" => TensorRef::from_array_view(([2,1,640],&path.c[..]))?
                ),
                &self.run_options,
            )?;
            let (_, logits) = outputs["outputs"].try_extract_tensor::<f32>()?;
            let (_, h) = outputs["output_states_1"].try_extract_tensor::<f32>()?;
            let (_, c) = outputs["output_states_2"].try_extract_tensor::<f32>()?;
            walk.push(index, Step::new(logits, size, h, c)?)?;
        }
        Ok(walk.finish().result)
    }
}

fn valid_frames(encoded: i64, available: usize) -> Result<usize> {
    usize::try_from(encoded)
        .map(|n| n.min(available))
        .map_err(|_| Error::Model("Invalid encoded length".into()))
}

#[test]
fn encoded_length_excludes_padding_and_never_indexes_past_the_tensor() {
    assert_eq!(valid_frames(7, 12).unwrap(), 7);
    assert_eq!(valid_frames(0, 12).unwrap(), 0);
    assert_eq!(valid_frames(13, 12).unwrap(), 12);
    assert!(valid_frames(-1, 12).is_err());
}
