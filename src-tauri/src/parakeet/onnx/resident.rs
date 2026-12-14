//! Whether the Windows Parakeet model stays loaded beside a Whisper run, the
//! background reload after a Whisper run had to unload it, and the cold load a
//! take records when it paid for one.

use std::cell::Cell;
use std::future::Future;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use super::slot::{Model, Slot};
use crate::transcription::engine_priority::{EnginePriority, EngineUse};

const GIB: u64 = 1 << 30;

/// Memory left free beyond both models: Whisper's decode buffers, ONNX
/// Runtime's arenas and everything else running on the machine.
pub(crate) const MARGIN_BYTES: u64 = 2 * GIB;

/// How long a reload waits after a Whisper run before it queues for the
/// engine. The next window of a Whisper upload starts well within it, so a
/// reload never evicts Whisper between two windows of one upload.
pub(crate) const SETTLE: Duration = Duration::from_secs(2);

/// Counts Whisper runs. A reload scheduled after one gives up once another starts.
pub(crate) static WHISPER_RUNS: AtomicU64 = AtomicU64::new(0);

/// What a Whisper run adds to memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WhisperRun {
    /// The model this run needs is already loaded, in the CPU cache or in the
    /// Vulkan sidecar; available memory already excludes it.
    Resident,
    /// The run loads the model on the CPU.
    Cpu { catalog_bytes: Option<u64> },
    /// The run loads the model in the Vulkan sidecar: a staging copy plus the
    /// device copy, both in system RAM on an integrated GPU.
    Vulkan { catalog_bytes: Option<u64> },
}

impl WhisperRun {
    fn added_bytes(self) -> Option<u64> {
        match self {
            Self::Resident => Some(0),
            Self::Cpu { catalog_bytes } => catalog_bytes.filter(|bytes| *bytes > 0),
            Self::Vulkan { catalog_bytes } => {
                catalog_bytes.filter(|bytes| *bytes > 0)?.checked_mul(2)
            }
        }
    }
}

/// With both models already loaded, they may stay together only while the
/// margin is still free.
pub(crate) fn headroom_left(available_bytes: Option<u64>) -> bool {
    available_bytes.is_some_and(|available| available >= MARGIN_BYTES)
}

/// Whether a Parakeet load must first drop the Whisper models: always when it
/// loads a model cold, and when the model is already loaded but the margin is
/// no longer free (or unknown).
pub(crate) fn parakeet_load_evicts_whisper(cold: bool, available_bytes: Option<u64>) -> bool {
    cold || !headroom_left(available_bytes)
}

/// Keeps Parakeet loaded beside a Whisper run when the run's model is already
/// resident and the margin is still free, or when both model sizes and the
/// available memory are known and both models fit with the margin to spare.
pub(crate) fn keep_both(
    parakeet_bytes: Option<u64>,
    run: WhisperRun,
    available_bytes: Option<u64>,
) -> bool {
    if run == WhisperRun::Resident {
        return headroom_left(available_bytes);
    }
    match (parakeet_bytes, run.added_bytes(), available_bytes) {
        (Some(parakeet), Some(whisper), Some(available)) => parakeet
            .checked_add(whisper)
            .and_then(|both| both.checked_add(MARGIN_BYTES))
            .is_some_and(|needed| needed <= available),
        _ => false,
    }
}

/// Bytes of the files under a loaded model's folder, a handful of files.
fn folder_bytes(directory: &Path) -> Option<u64> {
    let mut total = 0u64;
    let mut folders = vec![directory.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).ok()? {
            let entry = entry.ok()?;
            let metadata = entry.metadata().ok()?;
            if metadata.is_dir() {
                folders.push(entry.path());
            } else if metadata.is_file() {
                total = total.checked_add(metadata.len())?;
            }
        }
    }
    (total > 0).then_some(total)
}

/// Whether a Whisper run must unload the slot's model before it starts.
pub(crate) fn must_unload<M: Model>(
    slot: &Slot<M>,
    run: WhisperRun,
    available_bytes: Option<u64>,
) -> bool {
    slot.loaded_directory()
        .is_some_and(|directory| !keep_both(folder_bytes(&directory), run, available_bytes))
}

/// Whether Parakeet was unloaded for a Whisper run and should be brought back.
#[derive(Default)]
pub(crate) struct Restore(AtomicBool);

impl Restore {
    /// After a Whisper run's room check. Returns whether to reload Parakeet
    /// once the run ends: it is still selected, its slot is empty, and a
    /// Whisper run (this one or an earlier one) unloaded it.
    pub(crate) fn after_run(&self, unloaded_now: bool, slot_empty: bool, selected: bool) -> bool {
        if !selected {
            self.forget();
            return false;
        }
        if unloaded_now {
            self.0.store(true, Ordering::SeqCst);
        }
        slot_empty && self.0.load(Ordering::SeqCst)
    }

    /// Parakeet is no longer the thing to bring back: it was unloaded or
    /// deleted on purpose, the engine moved away from it, or a reload failed.
    pub(crate) fn forget(&self) {
        self.0.store(false, Ordering::SeqCst);
    }

    /// A load happened; returns whether a Whisper run had unloaded the model.
    pub(crate) fn loaded(&self) -> bool {
        self.0.swap(false, Ordering::SeqCst)
    }

    /// Runs the reload, with the local model gate held, while Parakeet is still
    /// to be restored. A failed load forgets it, so later Whisper runs never
    /// schedule it again. `None` when there was nothing to reload.
    pub(crate) async fn reload<F, Fut, E>(
        &self,
        selected: bool,
        slot_empty: bool,
        load: F,
    ) -> Option<Result<(), E>>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<(), E>>,
    {
        if !selected {
            self.forget();
            return None;
        }
        if !slot_empty || !self.0.load(Ordering::SeqCst) {
            return None;
        }
        let result = load().await;
        if result.is_err() {
            self.forget();
        }
        Some(result)
    }
}

/// Before a Whisper run, with the local model gate held: unloads the slot's
/// model only when both would not fit. Returns whether to reload it afterwards.
pub(crate) async fn make_room<M: Model>(
    slot: &Slot<M>,
    restore: &Restore,
    run: WhisperRun,
    available_bytes: Option<u64>,
    parakeet_selected: bool,
) -> bool {
    let unload = must_unload(slot, run, available_bytes);
    if unload {
        slot.unload().await;
    }
    restore.after_run(unload, slot.loaded_directory().is_none(), parakeet_selected)
}

/// Runs `reload` in one upload-window turn of `engine`: after the Whisper run
/// `run` has settled and released the engine, and behind every dictation that
/// waits for it. Gives up once another Whisper run starts. Returns whether
/// `reload` ran.
pub(crate) async fn reload_in_turn<F, Fut>(
    engine: &EnginePriority,
    runs: &AtomicU64,
    run: u64,
    reload: F,
) -> bool
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = ()>,
{
    let superseded = || runs.load(Ordering::SeqCst) != run;
    tokio::time::sleep(SETTLE).await;
    let Some(_turn) = engine.acquire(EngineUse::UploadWindow, superseded).await else {
        return false;
    };
    if superseded() {
        return false;
    }
    reload().await;
    true
}

/// A model load one take waited for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ColdLoad {
    pub ms: u64,
    /// The model had been unloaded for a Whisper run.
    pub after_whisper: bool,
}

impl ColdLoad {
    /// Records the load on take `generation`; numbers and a flag only.
    pub(crate) fn record(self, generation: u64) {
        let ms = self.ms.min(crate::observability::PARAKEET_COLD_LOAD_MAX_MS);
        log::info!(
            "parakeet_cold_load_ms={ms} after_whisper={}",
            self.after_whisper
        );
        crate::observability::update(generation, "parakeet_cold_load_ms", ms.into());
        crate::observability::update(
            generation,
            "parakeet_cold_load_after_whisper",
            self.after_whisper.into(),
        );
    }
}

tokio::task_local! {
    static COLD_LOAD: Cell<Option<ColdLoad>>;
}

/// Runs one take's Parakeet work and returns the load it paid for, if any.
pub(crate) async fn measure_cold_load<F: Future>(work: F) -> (F::Output, Option<ColdLoad>) {
    COLD_LOAD
        .scope(Cell::new(None), async {
            let output = work.await;
            (output, COLD_LOAD.with(Cell::take))
        })
        .await
}

/// Called after a cold load; counts only inside [`measure_cold_load`], so a
/// background load is never charged to a take.
pub(crate) fn note_cold_load(load: ColdLoad) {
    let _ = COLD_LOAD.try_with(|cell| cell.set(Some(load)));
}

/// Memory a new model can take without paging: the smaller of available
/// physical memory and the remaining commit charge, from `GlobalMemoryStatusEx`.
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
pub(crate) fn available_memory() -> Option<u64> {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: `status` is a live MEMORYSTATUSEX with `dwLength` set, as the API requires.
    unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
    Some(status.ullAvailPhys.min(status.ullAvailPageFile))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    const MB: u64 = 1 << 20;

    #[test]
    fn keeps_both_only_when_known_sizes_fit_with_the_margin() {
        use WhisperRun::{Cpu, Resident, Vulkan};
        let v3 = 670 * MB;
        let large = 3_095 * MB;
        let exact = v3 + large + MARGIN_BYTES;
        let cpu = |bytes| Cpu {
            catalog_bytes: Some(bytes),
        };
        let vulkan = |bytes| Vulkan {
            catalog_bytes: Some(bytes),
        };
        for (parakeet, run, available, keep, case) in [
            (
                Some(v3),
                cpu(large),
                Some(exact),
                true,
                "exactly at the budget",
            ),
            (
                Some(v3),
                cpu(large),
                Some(exact - 1),
                false,
                "one byte short",
            ),
            (
                Some(v3),
                cpu(large),
                Some(8 * GIB),
                true,
                "16 GB machine, 8 GB free",
            ),
            (
                Some(v3),
                cpu(1_549 * MB),
                Some(3 * GIB),
                false,
                "8 GB machine, 3 GB free",
            ),
            (
                Some(v3),
                vulkan(large),
                Some(exact),
                false,
                "Vulkan needs two copies",
            ),
            (
                Some(v3),
                vulkan(large),
                Some(exact + large),
                true,
                "Vulkan with room for both copies",
            ),
            (
                Some(v3),
                Resident,
                Some(MARGIN_BYTES),
                true,
                "Whisper loaded, margin still free",
            ),
            (
                Some(v3),
                Resident,
                Some(MARGIN_BYTES - 1),
                false,
                "Whisper loaded, margin gone",
            ),
            (
                Some(v3),
                Resident,
                None,
                false,
                "Whisper loaded, memory unknown",
            ),
            (
                None,
                Resident,
                Some(MARGIN_BYTES),
                true,
                "Whisper loaded, size not needed",
            ),
            (
                Some(v3),
                cpu(0),
                Some(64 * GIB),
                false,
                "zero catalog size is unknown",
            ),
            (
                Some(v3),
                Cpu {
                    catalog_bytes: None,
                },
                Some(64 * GIB),
                false,
                "unknown Whisper model",
            ),
            (
                Some(v3),
                Vulkan {
                    catalog_bytes: None,
                },
                Some(64 * GIB),
                false,
                "unknown Vulkan model",
            ),
            (
                None,
                cpu(large),
                Some(64 * GIB),
                false,
                "unknown Parakeet size",
            ),
            (
                Some(v3),
                cpu(large),
                None,
                false,
                "memory status unavailable",
            ),
            (
                Some(u64::MAX),
                cpu(1),
                Some(u64::MAX),
                false,
                "sizes overflow",
            ),
            (
                Some(v3),
                vulkan(u64::MAX),
                Some(u64::MAX),
                false,
                "Vulkan size overflows",
            ),
            (Some(v3), cpu(large), Some(0), false, "no free memory"),
        ] {
            assert_eq!(keep_both(parakeet, run, available), keep, "{case}");
        }
    }

    #[test]
    fn a_warm_parakeet_load_drops_whisper_once_the_margin_is_gone() {
        for (cold, available, evicts, case) in [
            (true, Some(64 * GIB), true, "cold load"),
            (true, None, true, "cold load, memory unknown"),
            (false, Some(MARGIN_BYTES), false, "warm, margin still free"),
            (false, Some(MARGIN_BYTES - 1), true, "warm, margin gone"),
            (false, None, true, "warm, memory unknown"),
        ] {
            assert_eq!(
                parakeet_load_evicts_whisper(cold, available),
                evicts,
                "{case}"
            );
        }
    }

    struct Loaded;
    impl Model for Loaded {
        fn transcribe_chunk(&mut self, _: &[f32]) -> Result<super::super::slot::Output, String> {
            Ok(Default::default())
        }
    }

    async fn loaded_slot(model_bytes: usize) -> (Slot<Loaded>, tempfile::TempDir) {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("encoder.onnx"), vec![0u8; model_bytes]).unwrap();
        std::fs::create_dir(folder.path().join("extra")).unwrap();
        std::fs::write(folder.path().join("extra").join("vocab.txt"), [0u8; 24]).unwrap();
        let slot = Slot::new(|_| Ok(Loaded));
        slot.load(
            folder.path().to_path_buf(),
            Arc::new(AtomicBool::new(false)),
        )
        .await
        .unwrap();
        assert_eq!(slot.loaded_directory().as_deref(), Some(folder.path()));
        (slot, folder)
    }

    fn cpu(bytes: u64) -> WhisperRun {
        WhisperRun::Cpu {
            catalog_bytes: Some(bytes),
        }
    }

    #[tokio::test]
    async fn a_whisper_run_with_enough_memory_leaves_parakeet_loaded() {
        let (slot, folder) = loaded_slot(1_000).await;
        let restore = Restore::default();
        let room = 1_024 + 500 + MARGIN_BYTES;

        assert!(!make_room(&slot, &restore, cpu(500), Some(room), true).await);
        assert_eq!(slot.loaded_directory().as_deref(), Some(folder.path()));
        assert!(
            must_unload(&slot, cpu(500), Some(room - 1)),
            "the nested file counts toward Parakeet's size"
        );
    }

    #[tokio::test]
    async fn both_windows_of_a_whisper_upload_keep_parakeet_on_a_16_gb_budget() {
        let (slot, folder) = loaded_slot(1_000).await;
        let restore = Restore::default();
        let large = 3 * GIB;
        let free_before = 6 * GIB;

        assert!(!make_room(&slot, &restore, cpu(large), Some(free_before), true).await);
        let free_with_whisper = free_before - large;
        assert!(
            must_unload(&slot, cpu(large), Some(free_with_whisper)),
            "counting the loaded Whisper model again would unload Parakeet"
        );
        assert!(
            !make_room(
                &slot,
                &restore,
                WhisperRun::Resident,
                Some(free_with_whisper),
                true
            )
            .await
        );
        assert_eq!(slot.loaded_directory().as_deref(), Some(folder.path()));
        assert!(
            must_unload(&slot, WhisperRun::Resident, Some(MARGIN_BYTES - 1)),
            "co-residency ends once the margin is gone"
        );
    }

    #[tokio::test]
    async fn a_whisper_run_short_of_memory_unloads_and_every_later_run_asks_for_the_reload() {
        let (slot, _folder) = loaded_slot(1_000).await;
        let restore = Restore::default();
        let short = 1_024 + 500 + MARGIN_BYTES - 1;

        assert!(make_room(&slot, &restore, cpu(500), Some(short), true).await);
        assert_eq!(slot.loaded_directory(), None);
        assert!(
            make_room(&slot, &restore, WhisperRun::Resident, Some(64 * GIB), true).await,
            "the next window of the same upload still ends with a reload"
        );

        let (slot, _folder) = loaded_slot(1_000).await;
        let restore = Restore::default();
        assert!(
            make_room(
                &slot,
                &restore,
                WhisperRun::Cpu {
                    catalog_bytes: None
                },
                Some(64 * GIB),
                true
            )
            .await,
            "an unknown Whisper model unloads"
        );
        assert_eq!(slot.loaded_directory(), None);
    }

    #[tokio::test]
    async fn a_whisper_run_never_reloads_parakeet_once_it_is_not_selected() {
        let (slot, _folder) = loaded_slot(1_000).await;
        let restore = Restore::default();
        assert!(make_room(&slot, &restore, cpu(500), Some(0), true).await);
        assert!(
            !make_room(&slot, &restore, cpu(500), Some(0), false).await,
            "the engine moved away from Parakeet"
        );
        assert!(
            !restore.after_run(false, true, true),
            "switching back does not bring back the old reload"
        );
    }

    #[tokio::test]
    async fn the_reload_runs_only_while_parakeet_is_still_to_be_restored() {
        let restore = Restore::default();
        let ran = AtomicBool::new(false);
        let ran_flag = &ran;
        let load = move || async move {
            ran_flag.store(true, Ordering::SeqCst);
            Ok::<(), ()>(())
        };
        assert_eq!(
            restore.reload(true, true, load).await,
            None,
            "nothing unloaded"
        );

        assert!(restore.after_run(true, true, true));
        assert_eq!(
            restore.reload(true, false, load).await,
            None,
            "already loaded"
        );
        assert_eq!(
            restore.reload(false, true, load).await,
            None,
            "engine switched away"
        );
        assert!(!ran.load(Ordering::SeqCst));
        assert!(
            !restore.after_run(false, true, true),
            "the switch forgot it"
        );

        assert!(restore.after_run(true, true, true));
        assert_eq!(restore.reload(true, true, load).await, Some(Ok(())));
        assert!(ran.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn a_failed_reload_is_never_scheduled_again() {
        let restore = Restore::default();
        assert!(restore.after_run(true, true, true));
        let failed = restore
            .reload(true, true, || async { Err::<(), _>("load failed") })
            .await;
        assert_eq!(failed, Some(Err("load failed")));
        assert!(
            !restore.after_run(false, true, true),
            "the next Whisper run schedules no reload"
        );
        assert_eq!(
            restore
                .reload(true, true, || async { Ok::<(), &str>(()) })
                .await,
            None
        );
    }

    #[test]
    fn a_load_reports_and_clears_a_whisper_unload() {
        let restore = Restore::default();
        assert!(!restore.loaded());
        restore.after_run(true, true, true);
        assert!(restore.loaded());
        assert!(!restore.loaded());
    }

    #[tokio::test(start_paused = true)]
    async fn the_reload_starts_after_the_whisper_turn_and_never_ahead_of_a_waiting_dictation() {
        let engine: &'static EnginePriority = Box::leak(Box::new(EnginePriority::new()));
        let runs: &'static AtomicU64 = Box::leak(Box::new(AtomicU64::new(1)));
        let order = Arc::new(Mutex::new(Vec::new()));
        let whisper = engine
            .acquire(EngineUse::Dictation, || false)
            .await
            .unwrap();

        let reload_order = order.clone();
        let reload = tokio::spawn(reload_in_turn(engine, runs, 1, move || async move {
            reload_order.lock().unwrap().push("reload");
        }));
        tokio::time::sleep(SETTLE * 3).await;
        assert!(
            order.lock().unwrap().is_empty(),
            "the Whisper turn is still held"
        );

        let dictation_order = order.clone();
        let dictation = tokio::spawn(async move {
            let _turn = engine
                .acquire(EngineUse::Dictation, || false)
                .await
                .unwrap();
            dictation_order.lock().unwrap().push("dictation");
            tokio::time::sleep(Duration::from_secs(1)).await;
            dictation_order.lock().unwrap().push("dictation done");
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(engine.dictation_pending());

        drop(whisper);
        dictation.await.unwrap();
        assert!(reload.await.unwrap());
        assert_eq!(
            *order.lock().unwrap(),
            ["dictation", "dictation done", "reload"]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_reload_gives_up_once_another_whisper_run_starts() {
        let engine: &'static EnginePriority = Box::leak(Box::new(EnginePriority::new()));
        let runs = AtomicU64::new(1);
        let ran = AtomicBool::new(false);
        let first = reload_in_turn(engine, &runs, 1, || async {
            ran.store(true, Ordering::SeqCst);
        });
        runs.fetch_add(1, Ordering::SeqCst);
        assert!(!first.await, "superseded while it settled");

        let whisper = engine
            .acquire(EngineUse::Dictation, || false)
            .await
            .unwrap();
        let waiting = reload_in_turn(engine, &runs, 2, || async {
            ran.store(true, Ordering::SeqCst);
        });
        tokio::pin!(waiting);
        assert!(tokio::time::timeout(SETTLE * 2, &mut waiting)
            .await
            .is_err());
        runs.fetch_add(1, Ordering::SeqCst);
        assert!(!waiting.await, "superseded while it waited for the engine");
        assert!(!ran.load(Ordering::SeqCst));
        drop(whisper);
    }

    #[tokio::test]
    async fn only_the_measured_take_is_charged_for_a_cold_load() {
        let load = ColdLoad {
            ms: 1_840,
            after_whisper: true,
        };
        note_cold_load(load);
        let ((), charged) = measure_cold_load(async { note_cold_load(load) }).await;
        assert_eq!(charged, Some(load));
        let ((), warm) = measure_cold_load(async {}).await;
        assert_eq!(warm, None);
    }
}
