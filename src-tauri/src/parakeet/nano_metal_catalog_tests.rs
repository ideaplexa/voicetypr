use crate::parakeet::nano_metal::{route, Route};

#[test]
fn full_cohere_is_outside_the_nano_metal_pilot() {
    for model in ["cohere-transcribe-2-8bit", "cohere-transcribe-2-full"] {
        assert_eq!(route(true, model, Some("en")), Route::Off);
    }
}
