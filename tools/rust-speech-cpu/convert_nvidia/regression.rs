#[path = "../src/frontend.rs"]
pub mod frontend;
#[path = "../src/math.rs"]
pub mod math;
#[path = "../src/kernels/matmul.rs"]
pub mod matmul;
#[path = "../src/kernels/ops.rs"]
pub mod ops;
mod kernels {
    pub use crate::{matmul, ops};
}
#[path = "../src/parakeet.rs"]
pub mod parakeet;
#[path = "../src/weights.rs"]
pub mod weights;

use parakeet::*;
use std::path::Path;

fn save(root: &Path, name: &str, data: &[f32]) -> std::io::Result<()> {
    let bytes: Vec<u8> = data.iter().flat_map(|v| v.to_le_bytes()).collect();
    std::fs::write(root.join(format!("rust-{name}.bin")), bytes)
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().collect();
    if args.len() != 5 {
        return Err("expected artifact, private fixture directory, precision, backend".into());
    }
    let root = Path::new(&args[2]);
    let precision = match args[3].to_str() {
        Some("f32") => Precision::F32,
        Some("rowq8") => Precision::RowQ8WeightsAndActivationsExperimental,
        _ => return Err("invalid precision".into()),
    };
    let backend = match args[4].to_str() {
        Some("scalar") => matmul::Backend::Scalar,
        Some("auto") => matmul::Backend::Auto,
        _ => return Err("invalid backend".into()),
    };
    let bytes = std::fs::read(&args[1])?;
    let model = Model::load(
        &bytes,
        Options {
            precision,
            backend,
            frontend: frontend::ReferenceMode::Nemo240,
            max_samples: 16000 * 30,
            max_weight_bytes: 3_000_000_000,
        },
    )?;
    drop(bytes);
    let pcm_bytes = std::fs::read(root.join("pcm.bin"))?;
    if pcm_bytes.len() != 20480 * 4 {
        return Err("invalid PCM fixture shape".into());
    }
    let pcm: Vec<f32> = pcm_bytes
        .chunks_exact(4)
        .map(|x| f32::from_le_bytes([x[0], x[1], x[2], x[3]]))
        .collect();
    let mel = model.frontend(&pcm)?;
    if mel.valid_frames != 129 || mel.raw_frames != 129 {
        return Err("invalid NeMo240 frame count".into());
    }
    save(root, "mel", &mel.data)?;
    let input = std::fs::read(root.join("features.bin"))?;
    if input.len() != 17 * 128 * 4 {
        return Err("invalid fixture shape".into());
    }
    let features: Vec<f32> = input
        .chunks_exact(4)
        .map(|x| f32::from_le_bytes([x[0], x[1], x[2], x[3]]))
        .collect();
    let mut encoded = model.subsample(&features, 17, 16)?;
    save(root, "subsample", &encoded.data)?;
    let positions = position_encoding(encoded.frames)?;
    save(root, "positions", &positions)?;
    for layer in 0..24 {
        encoded.data = model.encoder_layer(layer, &encoded, &positions, &|| false)?;
        save(root, &format!("layer-{layer}"), &encoded.data)?;
    }
    let mut state = PredictorState::default();
    for (index, token) in [BLANK, 7, 8111, 0].into_iter().enumerate() {
        let (prediction, next) = model.predict(token, &state)?;
        state = next;
        save(root, &format!("predict-{index}"), &prediction)?;
        for layer in 0..2 {
            save(
                root,
                &format!("hidden-{index}-{layer}"),
                &state.hidden[layer],
            )?;
            save(root, &format!("cell-{index}-{layer}"), &state.cell[layer])?;
        }
        let joint = model.joint(&encoded.data[..WIDTH], &prediction)?;
        save(root, &format!("joint-{index}"), &joint)?;
    }
    let result = model.decode(&encoded, &|| false)?;
    let mut ledger = String::from(
        "frame,token,runner,margin,duration,duration_runner,duration_margin,advance,forced\n",
    );
    for step in result.steps {
        ledger.push_str(&format!(
            "{},{},{},{},{},{},{},{},{}\n",
            step.frame,
            step.token,
            step.token_runner_up,
            step.token_margin,
            step.duration,
            step.duration_runner_up,
            step.duration_margin,
            step.advanced_frames,
            step.forced_symbol_limit
        ));
    }
    std::fs::write(root.join("rust-greedy.csv"), ledger)?;
    Ok(())
}

fn main() {
    if run().is_err() {
        eprintln!("parakeet_regression_failed");
        std::process::exit(1);
    }
}
