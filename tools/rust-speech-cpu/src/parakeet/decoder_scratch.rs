use super::{layer_team, lstm_cell, Error, Model, PredictorState, BLANK, HIDDEN};
use crate::kernels::matmul::{self, Q8Rows};
use crate::weights::TensorData;

const LSTM_WEIGHT_IH: [&str; 2] = [
    "decoder.prediction.dec_rnn.lstm.weight_ih_l0",
    "decoder.prediction.dec_rnn.lstm.weight_ih_l1",
];
const LSTM_BIAS_IH: [&str; 2] = [
    "decoder.prediction.dec_rnn.lstm.bias_ih_l0",
    "decoder.prediction.dec_rnn.lstm.bias_ih_l1",
];
const LSTM_WEIGHT_HH: [&str; 2] = [
    "decoder.prediction.dec_rnn.lstm.weight_hh_l0",
    "decoder.prediction.dec_rnn.lstm.weight_hh_l1",
];
const LSTM_BIAS_HH: [&str; 2] = [
    "decoder.prediction.dec_rnn.lstm.bias_hh_l0",
    "decoder.prediction.dec_rnn.lstm.bias_hh_l1",
];
const JOINT_PRED_WEIGHT: &str = "joint.pred.weight";
const JOINT_PRED_BIAS: &str = "joint.pred.bias";
const JOINT_NET_WEIGHT: &str = "joint.joint_net.2.weight";
const JOINT_NET_BIAS: &str = "joint.joint_net.2.bias";

pub(crate) struct DecoderScratch {
    pub(crate) prediction: PredictionScratch,
    pub(crate) joint: JointScratch,
}

pub(crate) struct PredictionScratch {
    pub(crate) next_state: PredictorState,
    pub(crate) hidden: Vec<f32>,
    pub(crate) quantized: Q8Rows,
    pub(crate) predictor: PredictorScratch,
}

pub(crate) struct JointScratch {
    pub(crate) input: Vec<f32>,
    pub(crate) logits: Vec<f32>,
    pub(crate) quantized: Q8Rows,
}

pub(crate) struct PredictorScratch {
    pub(crate) gates: Vec<f32>,
    pub(crate) recurrent: [Vec<f32>; 2],
    pub(crate) quantized: [Q8Rows; 3],
}

fn quantized_input() -> Q8Rows {
    Q8Rows {
        rows: 1,
        cols: HIDDEN,
        values: vec![0; HIDDEN],
        scales: vec![0.0],
    }
}

impl DecoderScratch {
    pub(crate) fn new() -> Self {
        Self {
            prediction: PredictionScratch {
                next_state: PredictorState::default(),
                hidden: vec![0.0; HIDDEN],
                quantized: quantized_input(),
                predictor: PredictorScratch {
                    gates: vec![0.0; 4 * HIDDEN],
                    recurrent: std::array::from_fn(|_| vec![0.0; 4 * HIDDEN]),
                    quantized: std::array::from_fn(|_| quantized_input()),
                },
            },
            joint: JointScratch {
                input: vec![0.0; HIDDEN],
                logits: vec![0.0; BLANK + 1 + 5],
                quantized: quantized_input(),
            },
        }
    }
}

impl Model {
    #[allow(dead_code)]
    pub fn predict(
        &self,
        token: usize,
        state: &PredictorState,
    ) -> Result<(Vec<f32>, PredictorState), Error> {
        let mut next = PredictorState::default();
        let mut output = vec![0.0; HIDDEN];
        let mut scratch = PredictorScratch {
            gates: vec![0.0; 4 * HIDDEN],
            recurrent: std::array::from_fn(|_| vec![0.0; 4 * HIDDEN]),
            quantized: std::array::from_fn(|_| quantized_input()),
        };
        self.predict_into(token, state, &mut next, &mut output, &mut scratch)?;
        Ok((output, next))
    }

    fn predict_into(
        &self,
        token: usize,
        state: &PredictorState,
        next: &mut PredictorState,
        output: &mut [f32],
        scratch: &mut PredictorScratch,
    ) -> Result<(), Error> {
        if token > BLANK
            || output.len() != HIDDEN
            || state
                .hidden
                .iter()
                .chain(&state.cell)
                .chain(&next.hidden)
                .chain(&next.cell)
                .any(|x| x.len() != HIDDEN)
        {
            return Err(Error::Shape);
        }
        if state
            .hidden
            .iter()
            .chain(&state.cell)
            .flatten()
            .any(|x| !x.is_finite())
        {
            return Err(Error::Numerical);
        }
        let embedding = self.f32("decoder.prediction.embed.weight")?;
        output.copy_from_slice(&embedding[token * HIDDEN..(token + 1) * HIDDEN]);
        if self.in_layer_team() {
            let gates = &mut scratch.gates;
            let [r0, r1] = &mut scratch.recurrent;
            let [q_input, q_h0, q_h1] = &mut scratch.quantized;
            let x: &[f32] = output;
            let (input, (first, second)) =
                crate::handoff_trace::region(crate::handoff_trace::Site::DecoderJoin, || {
                    rayon::join(
                        || {
                            crate::handoff_trace::task(|| {
                                self.layer0_input_gates(token, x, gates, q_input)
                            })
                        },
                        || {
                            rayon::join(
                                || {
                                    crate::handoff_trace::task(|| {
                                        self.lstm_linear(
                                            LSTM_WEIGHT_HH[0],
                                            LSTM_BIAS_HH[0],
                                            &state.hidden[0],
                                            r0,
                                            q_h0,
                                        )
                                    })
                                },
                                || {
                                    crate::handoff_trace::task(|| {
                                        self.lstm_linear(
                                            LSTM_WEIGHT_HH[1],
                                            LSTM_BIAS_HH[1],
                                            &state.hidden[1],
                                            r1,
                                            q_h1,
                                        )
                                    })
                                },
                            )
                        },
                    )
                });
            input?;
            first?;
            second?;
            let [cell, hidden] = [&mut next.cell[0], &mut next.hidden[0]];
            layer_team::lstm_cells(gates, r0, &state.cell[0], cell, hidden);
            output.copy_from_slice(&next.hidden[0]);
            self.lstm_linear(LSTM_WEIGHT_IH[1], LSTM_BIAS_IH[1], output, gates, q_input)?;
            let [cell, hidden] = [&mut next.cell[1], &mut next.hidden[1]];
            layer_team::lstm_cells(gates, r1, &state.cell[1], cell, hidden);
            output.copy_from_slice(&next.hidden[1]);
            return Ok(());
        }
        for layer in 0..2 {
            self.lstm_linear(
                LSTM_WEIGHT_IH[layer],
                LSTM_BIAS_IH[layer],
                output,
                &mut scratch.gates,
                &mut scratch.quantized[0],
            )?;
            self.lstm_linear(
                LSTM_WEIGHT_HH[layer],
                LSTM_BIAS_HH[layer],
                &state.hidden[layer],
                &mut scratch.recurrent[0],
                &mut scratch.quantized[1],
            )?;
            lstm_cell(
                &scratch.gates,
                &scratch.recurrent[0],
                &state.cell[layer],
                0,
                &mut next.cell[layer],
                &mut next.hidden[layer],
            );
            output.copy_from_slice(&next.hidden[layer]);
        }
        Ok(())
    }

    pub(crate) fn predict_step_into(
        &self,
        token: usize,
        state: &mut PredictorState,
        prediction: &mut [f32],
        scratch: &mut PredictionScratch,
    ) -> Result<(), Error> {
        self.predict_into(
            token,
            state,
            &mut scratch.next_state,
            &mut scratch.hidden,
            &mut scratch.predictor,
        )?;
        self.joint_row_into(
            JOINT_PRED_WEIGHT,
            JOINT_PRED_BIAS,
            &scratch.hidden,
            prediction,
            &mut scratch.quantized,
        )?;
        std::mem::swap(state, &mut scratch.next_state);
        Ok(())
    }

    fn joint_row_into(
        &self,
        weight_name: &str,
        bias_name: &str,
        input: &[f32],
        output: &mut [f32],
        quantized: &mut matmul::Q8Rows,
    ) -> Result<(), Error> {
        let tensor = self
            .weights
            .tensor(weight_name)
            .map_err(|_| Error::Weights)?;
        let bias = self.f32(bias_name)?;
        if self.in_layer_team() {
            if let (TensorData::RowQ8(weights), &[n, k]) = (&tensor.data, tensor.shape.as_slice()) {
                if k != input.len() || output.len() != n {
                    return Err(Error::Shape);
                }
                matmul::quantize_rows_into(input, 1, k, quantized)?;
                layer_team::matvec_q8(quantized, weights, bias, output, self.backend())?;
                return Ok(());
            }
        }
        let name = weight_name.strip_suffix(".weight").ok_or(Error::Weights)?;
        self.linear_tensor_into(name, tensor, input, 1, Some(bias), output, Some(quantized))
    }

    pub(crate) fn joint_projected_into(
        &self,
        encoder: &[f32],
        predictor: &[f32],
        scratch: &mut JointScratch,
    ) -> Result<(), Error> {
        if encoder.len() != HIDDEN || predictor.len() != HIDDEN {
            return Err(Error::Shape);
        }
        for (out, (&a, &b)) in scratch.input.iter_mut().zip(encoder.iter().zip(predictor)) {
            *out = (a + b).max(0.0);
        }
        self.joint_row_into(
            JOINT_NET_WEIGHT,
            JOINT_NET_BIAS,
            &scratch.input,
            &mut scratch.logits,
            &mut scratch.quantized,
        )
    }

    fn layer0_input_gates(
        &self,
        token: usize,
        embedding: &[f32],
        gates: &mut [f32],
        quantized: &mut matmul::Q8Rows,
    ) -> Result<(), Error> {
        if self.gate_memo.get(token, gates) {
            return Ok(());
        }
        self.lstm_linear(
            LSTM_WEIGHT_IH[0],
            LSTM_BIAS_IH[0],
            embedding,
            gates,
            quantized,
        )?;
        self.gate_memo.insert(token, gates);
        Ok(())
    }

    fn lstm_linear(
        &self,
        weight: &str,
        bias: &str,
        input: &[f32],
        output: &mut [f32],
        quantized: &mut matmul::Q8Rows,
    ) -> Result<(), Error> {
        let tensor = self.weights.tensor(weight).map_err(|_| Error::Weights)?;
        let bias = Some(self.f32(bias)?);
        match &tensor.data {
            TensorData::F32(w) if self.in_layer_team() => layer_team::matvec_f32_reference(
                input,
                w,
                4 * HIDDEN,
                HIDDEN,
                bias,
                output,
                self.backend(),
            )?,
            TensorData::F32(w) => matmul::linear_f32_weights(
                input,
                1,
                w,
                4 * HIDDEN,
                HIDDEN,
                bias,
                output,
                self.backend(),
            )?,
            TensorData::RowQ8(w) => {
                matmul::quantize_rows_into(input, 1, HIDDEN, quantized)?;
                matmul::linear_q8_weights(quantized, w, bias, output, self.backend())?
            }
            _ => return Err(Error::Weights),
        }
        Ok(())
    }
}
