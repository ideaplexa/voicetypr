use crate::parakeet::nano_metal::{route, Route};

#[test]
fn full_cohere_is_outside_the_nano_metal_pilot() {
    assert_eq!(
        route(true, "cohere-transcribe-2-full", Some("en")),
        Route::Off
    );
}
