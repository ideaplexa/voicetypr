#![allow(dead_code)]
#[cfg(feature = "affine-bench")]
#[path = "../src/affine_bench.rs"]
mod affine_bench;
#[path = "../src/math.rs"]
mod math;
#[cfg(feature = "affine-bench")]
use api::Error;
#[cfg(feature = "affine-bench")]
use weights::digest;

#[path = "../src/frontend.rs"]
mod frontend;
#[path = "../src/kernels/matmul.rs"]
pub mod matmul;
#[path = "../src/kernels/ops.rs"]
pub mod ops;
mod kernels {
    pub use crate::{matmul, ops};
}
mod weights {
    pub fn linear_fixture(q8: bool) -> Weights {
        let w: Vec<f32> = (0..9 * 33).map(|i| (i % 29) as f32 / 17. - 0.5).collect();
        let data = if q8 {
            TensorData::RowQ8(std::sync::Arc::new(
                crate::matmul::Q8Weights::new(crate::matmul::quantize_rows(&w, 9, 33).unwrap())
                    .unwrap(),
            ))
        } else {
            TensorData::F32(std::sync::Arc::new(
                crate::matmul::F32Weights::new(w).unwrap(),
            ))
        };
        Weights {
            metadata: Default::default(),
            tensors: [(
                "l.weight".into(),
                Tensor {
                    shape: vec![9, 33],
                    data,
                },
            )]
            .into(),
        }
    }
    pub fn fixture() -> Weights {
        Weights {
            metadata: Default::default(),
            tensors: Default::default(),
        }
    }
    include!("../src/weights.rs");
}
mod parakeet {
    #[cfg(feature = "host")]
    #[test]
    fn production_parallel_linear_matches_serial_and_rejects_bad_q8() {
        for q8 in [false, true] {
            let mut model = fixture();
            model.weights = crate::weights::linear_fixture(q8);
            for rows in [2, 3, 7, 17, 31] {
                let x: Vec<f32> = (0..rows * 33)
                    .map(|i| (i % 23) as f32 / 19. - 0.5)
                    .collect();
                model.set_threads(1).unwrap();
                assert!(model.executor.is_none());
                let expected = model.linear("l", &x, rows, false).unwrap();
                for count in [2, 4, 8] {
                    model.set_threads(count).unwrap();
                    assert!(model.executor.is_some());
                    let actual = model.linear("l", &x, rows, false).unwrap();
                    assert_eq!(
                        expected.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                        actual.iter().map(|x| x.to_bits()).collect::<Vec<_>>()
                    );
                    let q = matmul::quantize_rows(&x, rows, 33).unwrap();
                    assert_eq!(
                        actual,
                        model
                            .linear_with_q8("l", &x, rows, false, Some(&q))
                            .unwrap()
                    );
                    let mut bad = q.clone();
                    bad.rows += 2;
                    assert_eq!(
                        model.linear_with_q8("l", &x, rows, false, Some(&bad)),
                        Err(Error::Shape)
                    );
                    let mut bad = q.clone();
                    bad.cols += 1;
                    assert_eq!(
                        model.linear_with_q8("l", &x, rows, false, Some(&bad)),
                        Err(Error::Shape)
                    );
                    let mut bad = q.clone();
                    bad.values.pop();
                    assert_eq!(
                        model.linear_with_q8("l", &x, rows, false, Some(&bad)),
                        Err(Error::Shape)
                    );
                    let mut bad = q;
                    bad.scales.pop();
                    assert_eq!(
                        model.linear_with_q8("l", &x, rows, false, Some(&bad)),
                        Err(Error::Shape)
                    );
                }
            }
            model.set_threads(1).unwrap();
            assert!(model.executor.is_none());
        }
    }
    pub fn fixture() -> Model {
        Model {
            #[cfg(feature = "host")]
            executor: None,
            #[cfg(feature = "affine-bench")]
            affine_fixture: None,
            #[cfg(feature = "affine-bench")]
            math_mode: MathMode::Reference,
            #[cfg(feature = "affine-bench")]
            layer17_policy: false,
            #[cfg(feature = "affine-bench")]
            layer_pool: None,
            #[cfg(feature = "affine-bench")]
            threads: 1,
            weights: crate::weights::fixture(),
            options: Options {
                precision: Precision::F32,
                backend: matmul::Backend::Scalar,
                frontend: ReferenceMode::GgmlPinned,
                max_samples: 320,
                max_weight_bytes: 0,
            },
        }
    }
    include!("../src/parakeet.rs");
}
#[cfg(feature = "host")]
#[path = "../src/executor.rs"]
mod executor;
mod text {
    include!("../src/text.rs");
    pub fn fixture() -> Tokenizer {
        Tokenizer {
            pieces: vec![Piece::Unknown],
            unk_surface: String::new(),
            normalizer: Normalizer::default(),
        }
    }
}
mod api {
    include!("../src/api.rs");

    fn fixture(buffered: usize) -> Handle {
        Handle::Session(Run {
            model: Arc::new(ReadyModel {
                graph: crate::parakeet::fixture(),
                tokenizer: crate::text::fixture(),
            }),
            generation: 1,
            cancelled: AtomicBool::new(false),
            progress: Mutex::new(Progress::Feeding(vec![0.25; buffered])),
        })
    }
    fn status(handle: &Handle) -> u32 {
        let mut info = Summary {
            size: size_of::<Summary>() as u32,
            version: ABI,
            ..Summary::default()
        };
        unsafe {
            vt_speech_v1_result(
                handle,
                1,
                &mut info,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                0,
            )
        }
    }
    fn assert_failed(handle: &Handle, error: Error) {
        let Handle::Session(run) = handle else {
            panic!("fixture")
        };
        assert!(matches!(&*run.progress.lock().unwrap(),Progress::Failed(e) if *e==error));
        assert_eq!(status(handle), error as u32);
        assert_eq!(
            unsafe { vt_speech_v1_feed(handle, 1, ptr::null(), 0, 0) },
            Error::State as u32
        );
    }
    #[test]
    fn final_feed_limit_discards_pcm_and_returns_terminal_limit() {
        let handle = fixture(320);
        assert_eq!(
            unsafe { vt_speech_v1_feed(&handle, 1, [0.].as_ptr(), 1, 1) },
            Error::Limit as u32
        );
        assert_failed(&handle, Error::Limit);
    }
    #[test]
    fn final_feed_nan_discards_pcm_and_returns_terminal_numerical() {
        let handle = fixture(12);
        assert_eq!(
            unsafe { vt_speech_v1_feed(&handle, 1, [f32::NAN].as_ptr(), 1, 1) },
            Error::Numerical as u32
        );
        assert_failed(&handle, Error::Numerical);
    }
    #[test]
    fn final_feed_invalid_buffer_is_terminal_but_invalid_call_is_not() {
        let handle = fixture(12);
        assert_eq!(
            unsafe { vt_speech_v1_feed(ptr::null(), 1, ptr::null(), 1, 1) },
            Error::Argument as u32
        );
        assert_eq!(
            unsafe { vt_speech_v1_feed(&handle, 2, ptr::null(), 1, 1) },
            Error::Generation as u32
        );
        assert_eq!(
            unsafe { vt_speech_v1_feed(&handle, 1, ptr::null(), 1, 2) },
            Error::Argument as u32
        );
        assert_eq!(status(&handle), Error::Pending as u32);
        assert_eq!(
            unsafe { vt_speech_v1_feed(&handle, 1, ptr::null(), 1, 1) },
            Error::Argument as u32
        );
        assert_failed(&handle, Error::Argument);
    }
    #[test]
    fn malformed_nonfinal_chunk_preserves_pcm_and_can_retry() {
        let handle = fixture(12);
        assert_eq!(
            unsafe { vt_speech_v1_feed(&handle, 1, [f32::NAN].as_ptr(), 1, 0) },
            Error::Numerical as u32
        );
        assert_eq!(
            unsafe { vt_speech_v1_feed(&handle, 1, ptr::null(), 309, 0) },
            Error::Limit as u32
        );
        assert_eq!(status(&handle), Error::Pending as u32);
        assert_eq!(
            unsafe { vt_speech_v1_feed(&handle, 1, [0.5].as_ptr(), 1, 0) },
            OK
        );
        let Handle::Session(run) = &handle else {
            panic!("fixture")
        };
        let p = run.progress.lock().unwrap();
        let Progress::Feeding(pcm) = &*p else {
            panic!("feeding")
        };
        assert_eq!(&pcm[..12], &[0.25; 12]);
        assert_eq!(pcm[12], 0.5);
    }
}
