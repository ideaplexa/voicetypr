pub(crate) mod policy;
use super::Reason;
#[cfg(target_os = "macos")]
use crate::context_capture::macos::command as platform;
#[cfg(target_os = "windows")]
use crate::insertion::return_to_field::windows::command as platform;
use std::time::Instant;

pub(crate) struct Selection {
    field: platform::Field,
    pub(super) content: policy::Content,
    keys: u64,
    permit: crate::recording::secure_input::StartPermit,
}
impl std::fmt::Debug for Selection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.content.fmt(f)
    }
}
impl Selection {
    pub(super) fn safe<R: tauri::Runtime>(&self, app: &tauri::AppHandle<R>) -> bool {
        self.permit.is_current(app) && !keytrigger::backend::secure_input_enabled()
    }
    pub(super) async fn capture(
        permit: crate::recording::secure_input::StartPermit,
    ) -> Result<Self, Reason> {
        let keys = keytrigger::text_key_downs();
        let deadline = Instant::now() + crate::context_capture::BUDGET;
        static WORKER: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
        let worker = WORKER.try_acquire().map_err(|_| Reason::Timeout)?;
        let job = tokio::task::spawn_blocking(move || {
            let _worker = worker;
            platform::read(deadline, None)
        });
        let (field, content) = tokio::time::timeout_at(deadline.into(), job)
            .await
            .map_err(|_| Reason::Timeout)?
            .map_err(|_| Reason::Unknown)??;
        if keys != keytrigger::text_key_downs() {
            return Err(Reason::SelectionChanged);
        }
        Ok(Self {
            field,
            content,
            keys,
            permit,
        })
    }
    pub(super) fn check<R: tauri::Runtime>(&self, app: &tauri::AppHandle<R>) -> Result<(), Reason> {
        let secure = || keytrigger::backend::secure_input_enabled() || !self.permit.is_current(app);
        policy::guard(
            secure(),
            self.keys == keytrigger::text_key_downs(),
            true,
            true,
        )?;
        let deadline = Instant::now() + crate::context_capture::BUDGET;
        let (_, now) =
            platform::read(deadline, Some(&self.field)).map_err(|reason| match reason {
                Reason::FocusChanged | Reason::SecureOrUnsupported => reason,
                _ => Reason::SelectionChanged,
            })?;
        if Instant::now() >= deadline {
            return Err(Reason::Timeout);
        }
        policy::guard(
            secure(),
            self.keys == keytrigger::text_key_downs(),
            true,
            now == self.content,
        )
    }
}
