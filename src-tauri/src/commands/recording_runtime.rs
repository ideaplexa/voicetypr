//! Native I/O boundary for headless command-path regression tests.
//! Production always uses Wry; MockRuntime never opens a device or native UI.
use tauri::{AppHandle, Runtime};

pub trait RecordingRuntime: Runtime {
    fn native(app: &AppHandle<Self>) -> Option<&AppHandle>;
    fn validate(
        app: &AppHandle<Self>,
    ) -> impl std::future::Future<Output = Result<(), crate::outcome::Told>> + Send;
}

impl RecordingRuntime for tauri::Wry {
    fn native(app: &AppHandle<Self>) -> Option<&AppHandle> {
        Some(app)
    }

    async fn validate(app: &AppHandle<Self>) -> Result<(), crate::outcome::Told> {
        super::audio::validate_recording_requirements(app).await?;
        // A take needs room on the disk its capture is written to.
        use tauri::Manager;
        let free = app
            .path()
            .app_data_dir()
            .ok()
            .and_then(|dir| crate::recording::storage::free_bytes(&dir));
        match crate::recording::storage::start_refusal(free) {
            Some(refusal) => Err(crate::outcome::fail_now(
                app,
                crate::outcome::Outcome::Refused(refusal),
                "Not enough disk space to record",
            )),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
impl RecordingRuntime for tauri::test::MockRuntime {
    fn native(_: &AppHandle<Self>) -> Option<&AppHandle> {
        None
    }

    async fn validate(app: &AppHandle<Self>) -> Result<(), crate::outcome::Told> {
        use tauri::Manager;
        // Device/model availability is the mocked I/O; license waiting and
        // request ownership still run through the real command.
        let state = app.state::<crate::AppState>();
        match crate::license::recording_readiness::wait_for_recording_license(&state.license_cache)
            .await
        {
            super::audio::RecordingLicenseState::Ready => Ok(()),
            _ => Err(crate::outcome::fail_now(
                app,
                crate::outcome::Outcome::Refused(crate::outcome::Refusal::LicenseCheckFailed),
                "Recording license unavailable",
            )),
        }
    }
}
