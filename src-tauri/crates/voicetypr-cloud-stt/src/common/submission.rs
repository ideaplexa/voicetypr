use super::error::SttError;

tokio::task_local! {
    static CAN_SUBMIT: Box<dyn Fn() -> bool + Send + Sync>;
}

pub async fn guard_submissions<T>(
    check: impl Fn() -> bool + Send + Sync + 'static,
    attempt: impl std::future::Future<Output = T>,
) -> T {
    CAN_SUBMIT.scope(Box::new(check), attempt).await
}

pub fn check_submission() -> Result<(), SttError> {
    if matches!(CAN_SUBMIT.try_with(|check| check()), Ok(false)) {
        return Err(SttError::SourceChanged);
    }
    Ok(())
}
