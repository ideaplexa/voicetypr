use super::text::{self, Thresholds, WordProbs};
use super::{accept, artifact, Light, Reason};
use sha2::{Digest, Sha256};

const EVERYTHING: &str = r#"{"thresholds": {
    "NONE_STRIP": {"*": 0.0}, "COMMA": {"*": 0.0}, "PERIOD": {"*": 0.0}, "QUESTION": {"*": 0.0},
    "EXCLAMATION": {"*": 0.0}, "COLON_OR_SEMI": {"*": 0.0},
    "LOWER": {"*": 0.0}, "TITLE": {"*": 0.0}, "UPPER": {"*": 0.0}}}"#;

const SAMPLES: &[&str] = &[
    "send the report to anna , then call back",
    "\"quoted words\" (and brackets) end here",
    "- a list item\n- another item\n\nnew paragraph after it",
    "die straße ist lang und der fluss ist breit",
    "version 2.1 ships on 3/4 at 10:30 for $40",
    "ΣΟΦΟΣ λογος and İstanbul ǆungla ﬁne",
    "well... so what?! the end",
    ", leading mark then words",
    "email me at a.b@example.com or visit example.com/path",
    "tab\tseparated  double  spaced words",
];

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }

    fn probs(&mut self) -> WordProbs {
        WordProbs {
            punct: std::array::from_fn(|_| self.next()),
            case: std::array::from_fn(|_| self.next()),
        }
    }
}

fn light_output(formatted: &str, tagged: String) -> String {
    accept(formatted, tagged).unwrap_or_else(|_| formatted.to_owned())
}

#[test]
fn local_light_never_changes_a_word() {
    let everything = Thresholds::parse(EVERYTHING).unwrap();
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut rejected = 0;
    for formatted in SAMPLES {
        let words = text::split_words(formatted);
        for _ in 0..200 {
            let probs: Vec<_> = words.iter().map(|_| Some(rng.probs())).collect();
            let tagged = text::render(formatted, &words, &probs, &everything, "de", &[]);
            let tagged_words_kept = text::same_words(formatted, &tagged);
            rejected += usize::from(!tagged_words_kept);
            let output = light_output(formatted, tagged.clone());
            assert!(text::same_words(formatted, &output), "{formatted:?}");
            assert_eq!(output == tagged, tagged_words_kept, "{formatted:?}");
        }
    }
    assert!(
        rejected > 0,
        "the samples must make the tagger change a word"
    );

    for (formatted, candidate) in [
        ("send it to anna", "send it to Anna."),
        ("so what", "So, what?"),
        ("one two", "one: two"),
        ("really?", "really."),
        ("\"gut.\" so", "\"gut\", so"),
    ] {
        assert_eq!(light_output(formatted, candidate.into()), candidate);
    }
    for (formatted, candidate) in [
        ("send it to anna", "send to anna"),
        ("send it to anna", "send it to anna now"),
        ("die straße", "die STRASSE"),
        ("version 2.1", "version 2,1."),
        ("version 2.1", "version 21"),
        ("first line\nsecond line", "first line, second line"),
        ("two  spaces", "twospaces"),
        ("up 50% today", "up 50. today"),
        ("in C# now", "in C. now"),
        ("*urgent* note", "urgent note"),
    ] {
        assert_eq!(
            accept(formatted, candidate.into()),
            Err(Reason::Guard(
                crate::ai::output_guard::OutputGuardReason::ChangedContent
            ))
        );
        assert_eq!(light_output(formatted, candidate.into()), formatted);
    }
}

#[test]
fn local_light_renders_as_the_frozen_tagger() {
    let thresholds = artifact::thresholds().expect("frozen thresholds verify");
    let probs = |punct: [f32; 7], case: [f32; 4]| Some(WordProbs { punct, case });
    let keep = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    let as_is = [1.0, 0.0, 0.0, 0.0];
    let input = "ja \"gut\" , dann haus";
    let words = text::split_words(input);
    assert_eq!(words.len(), 4);
    let tagged = |language: &str, period: f32, comma: f32| {
        text::render(
            input,
            &words,
            &[
                probs([0.0, 0.0, comma, 0.0, 0.0, 0.0, 0.0], as_is),
                probs([0.0, 0.0, 0.0, period, 0.0, 0.0, 0.0], as_is),
                probs(keep, as_is),
                probs(keep, [0.0, 0.0, 0.95, 0.0]),
            ],
            thresholds,
            &text::group(Some(language)),
            &[],
        )
    };
    assert_eq!(tagged("de", 0.62, 0.97), "ja, \"gut\". dann Haus");
    assert_eq!(
        tagged("de-AT", 0.62 - 4e-7, 0.97 - 4e-7),
        "ja, \"gut\". dann Haus"
    );
    assert_eq!(tagged("en", 0.62 - 1e-6, 0.96), "ja \"gut\" , dann haus");
    assert_eq!(tagged("de_DE", 0.62, 0.97), "ja, \"gut\". dann Haus");
}

#[test]
fn local_light_artifact_pins_its_licence_and_thresholds() {
    let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("models/local-light");
    let current = artifact::current().expect("this test platform has a tagger artifact");
    for name in [
        "LICENSE",
        "MODIFIED-WEIGHTS.txt",
        "NOTICE",
        "GEMMA-TERMS-OF-USE.txt",
    ] {
        let file = current
            .files
            .iter()
            .find(|file| file.name == name)
            .expect("shared licence file is pinned");
        let bytes = std::fs::read(base.join(file.name)).unwrap();
        assert_eq!(bytes.len() as u64, file.size, "{}", file.name);
        assert_eq!(
            format!("{:x}", Sha256::digest(&bytes)),
            file.sha256,
            "{}",
            file.name
        );
    }
    assert!(current.files.iter().any(|file| {
        file.name == artifact::TOKENIZER && file.size > 0 && file.sha256.len() == 64
    }));
    assert_eq!(
        format!("{:x}", Sha256::digest(artifact::THRESHOLDS)),
        artifact::THRESHOLDS_SHA256
    );
    assert!(artifact::thresholds().is_some());
    assert!(current.revision.len() == 40 && current.files[0].sha256.starts_with(current.revision));
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_detached_engine_run_keeps_the_install_lease_after_the_take_gives_up() {
    let dir = tempfile::tempdir().unwrap();
    let light = Light::new(dir.path());
    let (started, release) = light.engine.pause_next_run_for_test();
    let cancel = tokio_util::sync::CancellationToken::new();
    let attempt = tokio::spawn({
        let light = light.clone();
        let cancel = cancel.clone();
        async move {
            light
                .attempt("send it to anna", Some("en"), &[], &cancel)
                .await
        }
    });
    started.await.unwrap();
    cancel.cancel();
    assert_eq!(attempt.await.unwrap(), Err(Reason::Denied));
    assert!(
        light.installed.clone().try_write().is_err(),
        "the detached engine run must keep delivery from replacing the install"
    );
    release.send(()).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if let Ok(write) = light.installed.clone().try_write() {
                drop(write);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn local_light_without_its_model_keeps_formatted_text() {
    let dir = tempfile::tempdir().unwrap();
    let light = Light::new(dir.path());
    let cancel = tokio_util::sync::CancellationToken::new();
    let result = light
        .attempt("send it to anna", Some("en"), &[], &cancel)
        .await;
    // The runtime is checked before the model: a machine without it says so.
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    let expected = if crate::parakeet::onnx::runtime::initialize().is_ok() {
        Reason::Missing
    } else {
        Reason::Unsupported
    };
    #[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
    let expected = Reason::Unsupported;
    assert_eq!(result, Err(expected));
    cancel.cancel();
    assert_eq!(
        light
            .attempt("send it to anna", Some("en"), &[], &cancel)
            .await,
        Err(Reason::Denied)
    );
}

#[test]
fn local_light_keeps_the_case_of_chosen_and_code_like_words() {
    let thresholds = artifact::thresholds().expect("frozen thresholds verify");
    let input = "das iphone von McDonald und v2 ist neu";
    let words = text::split_words(input);
    let title = Some(WordProbs {
        punct: [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        case: [0.0, 0.0, 0.99, 0.0],
    });
    let probs = vec![title; words.len()];
    assert_eq!(
        text::render(input, &words, &probs, thresholds, "de", &["iphone".into()]),
        "Das iphone Von McDonald Und v2 Ist Neu"
    );
}

#[test]
fn local_light_sidecar_never_compiles_a_model_on_the_users_mac() {
    let tagger = include_str!("../../../../sidecar/parakeet-swift/Sources/LightTagger.swift");
    assert!(
        !tagger.contains("compileModel"),
        "compiling a model writes a temp copy of it; ship the compiled .mlmodelc"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn local_light_leaves_no_compiled_copy_in_the_users_cache() {
    let sidecar = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
        "../sidecar/parakeet-swift/dist/parakeet-sidecar-{}-apple-darwin",
        std::env::consts::ARCH
    ));
    let status = std::process::Command::new(&sidecar)
        .args(["--light-cache-harness", artifact::WEIGHTS])
        .status()
        .expect("build.rs builds the Parakeet sidecar on macOS");
    assert!(
        status.success(),
        "the sidecar must delete Core ML's compiled copy of the tagger"
    );
}
