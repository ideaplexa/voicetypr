fn future_size<F: std::future::Future>(_never_called: impl FnOnce() -> F) -> usize {
    std::mem::size_of::<F>()
}

#[allow(unreachable_code, unused_variables)]
#[test]
fn routing_a_take_adds_almost_nothing_to_the_engine_future() {
    let route = future_size(|| {
        super::route_once(
            unreachable!(),
            unreachable!(),
            unreachable!(),
            unreachable!(),
            unreachable!(),
        )
    });
    let engine = future_size(|| {
        super::route_engine(
            unreachable!(),
            unreachable!(),
            unreachable!(),
            unreachable!(),
            unreachable!(),
        )
    });
    // Every transcription command future nests this one several times.
    assert!(
        route <= engine + 256,
        "route_once {route} bytes, route_engine {engine}"
    );
}
