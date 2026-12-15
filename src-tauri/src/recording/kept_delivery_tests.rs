use super::*;
use crate::commands::text::{Inserted, PasteError, RetryPaste};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

type Answer = Result<Inserted, PasteError>;

pub(in crate::recording::kept) struct DeliveryIo {
    pub(in crate::recording::kept) paste: bool,
    answers: Mutex<VecDeque<Answer>>,
    decodes: AtomicUsize,
    copies: AtomicUsize,
    posts: AtomicUsize,
    pause: bool,
    posted: bool,
    entered: tokio::sync::Notify,
    finish: tokio::sync::Notify,
}

impl DeliveryIo {
    fn new(answers: impl IntoIterator<Item = Answer>) -> Self {
        Self {
            paste: true,
            answers: Mutex::new(answers.into_iter().collect()),
            decodes: Default::default(),
            copies: Default::default(),
            posts: Default::default(),
            pause: false,
            posted: false,
            entered: Default::default(),
            finish: Default::default(),
        }
    }

    pub(in crate::recording::kept) fn recognize(&self) -> delivery::Recognized {
        self.decodes.fetch_add(1, SeqCst);
        delivery::Recognized {
            text: "fixture".to_owned(),
            model: "test".to_owned(),
            writing: None,
        }
    }

    pub(in crate::recording::kept) async fn insert(&self, receipt: RetryPaste) -> Answer {
        let answer = self.answers.lock().unwrap().pop_front().unwrap();
        if self.posted || answer == Ok(Inserted::Posted) {
            assert!(receipt.seal_dispatch_for_test());
            receipt.mark_posted_for_test();
            self.posts.fetch_add(1, SeqCst);
        }
        if self.pause {
            self.entered.notify_one();
            self.finish.notified().await;
        }
        answer
    }

    pub(in crate::recording::kept) fn copy(&self) -> Result<(), String> {
        self.copies.fetch_add(1, SeqCst);
        Ok(())
    }
}

fn run(name: &str, body: impl std::future::Future<Output = ()>) {
    if child(&format!("delivery_tests::{name}")) {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap()
            .block_on(body);
    }
}

#[test]
fn failed_delivery_reuses_one_history_row_and_never_recopies() {
    run(
        "failed_delivery_reuses_one_history_row_and_never_recopies",
        async {
            use crate::recording::queue::HeldReason;
            let fixture = Fixture::new();
            let app = fixture.app.handle();
            app.manage(DeliveryIo::new([
                Err(PasteError::Busy),
                Err(PasteError::Failed),
                Ok(Inserted::Held(HeldReason::NotInFront)),
                Ok(Inserted::Posted),
            ]));
            let history = app.store("transcriptions").unwrap();
            let io = app.state::<DeliveryIo>();
            for issue in [
                DeliveryIssue::Busy,
                DeliveryIssue::Paste,
                DeliveryIssue::Target,
            ] {
                assert_eq!(
                    retry_kept_dictation(app.clone(), fixture.id.clone(), None).await,
                    Err("Text delivery failed".into())
                );
                assert_eq!(io.copies.load(SeqCst), 0);
                assert_eq!(io.posts.load(SeqCst), 0);
                assert_eq!(io.decodes.load(SeqCst), 1);
                let mut store = STORE.lock().unwrap();
                let clip = &mut store.clips[0];
                assert_eq!(clip.recovery.delivery_issue, Some(issue));
                assert!(!clip.recovery.retry_failed);
                assert!(clip.path.exists() && !clip.busy);
                assert!(!std::fs::read_to_string(&fixture.index)
                    .unwrap()
                    .contains("fixture"));
                if issue == DeliveryIssue::Busy {
                    let key = history.keys().pop().unwrap();
                    let mut row = history.get(&key).unwrap();
                    history.delete(key);
                    row["timestamp"] = "2020-01-01T00:00:00Z".into();
                    history.set("2020-01-01T00:00:00Z", row);
                    history.set(
                        "2020-01-01T00:01:00Z",
                        serde_json::json!({"text":"fixture","model":"test"}),
                    );
                    history.save().unwrap();
                    clip.source = Arc::new(Mutex::new(Source::Restored));
                }
            }
            assert_eq!(
                retry_kept_dictation(app.clone(), fixture.id.clone(), None).await,
                Ok(())
            );
            assert_eq!(io.posts.load(SeqCst), 1);
            assert_eq!(io.copies.load(SeqCst), 0);
            assert_eq!(io.decodes.load(SeqCst), 1);
            assert_eq!(history.length(), 2);
            assert!(!fixture.path.exists());
            assert!(retry_kept_dictation(app.clone(), fixture.id.clone(), None)
                .await
                .is_err());
        },
    );
}

#[test]
fn a_history_failure_does_not_suppress_copy_or_repeat_it_when_saving() {
    run(
        "a_history_failure_does_not_suppress_copy_or_repeat_it_when_saving",
        async {
            let fixture = Fixture::new();
            let app = fixture.app.handle();
            app.manage(DeliveryIo {
                paste: false,
                ..DeliveryIo::new([])
            });
            let history = app.store("transcriptions").unwrap();
            let path = app.path().app_data_dir().unwrap().join("transcriptions");
            std::fs::create_dir(&path).unwrap();
            assert_eq!(
                retry_kept_dictation(app.clone(), fixture.id.clone(), None).await,
                Err("Could not save to History".into())
            );
            assert_eq!(history.length(), 0);
            assert!(fixture.path.exists());
            assert_eq!(
                STORE.lock().unwrap().clips[0].recovery.delivery_issue,
                Some(DeliveryIssue::Save)
            );
            std::fs::remove_dir(path).unwrap();
            assert_eq!(
                retry_kept_dictation(app.clone(), fixture.id.clone(), None).await,
                Ok(())
            );
            let io = app.state::<DeliveryIo>();
            assert_eq!(io.copies.load(SeqCst), 1);
            assert_eq!(io.decodes.load(SeqCst), 1);
            assert_eq!(history.length(), 1);
            assert!(!fixture.path.exists());
        },
    );
}

#[test]
fn cancel_around_the_key_respects_the_receipt_and_newer_take() {
    run(
        "cancel_around_the_key_respects_the_receipt_and_newer_take",
        async {
            for (posted, replace) in [(false, false), (true, false), (false, true), (true, true)] {
                let fixture = Fixture::new();
                let app = fixture.app.handle();
                app.manage(DeliveryIo {
                    pause: true,
                    ..DeliveryIo::new([if posted {
                        Ok(Inserted::Posted)
                    } else {
                        Err(PasteError::Discarded)
                    }])
                });
                let io = app.state::<DeliveryIo>();
                let retry =
                    tokio::spawn(retry_kept_dictation(app.clone(), fixture.id.clone(), None));
                tokio::time::timeout(Duration::from_secs(5), io.entered.notified())
                    .await
                    .unwrap();
                let newer = if replace {
                    Some(publish_start(app))
                } else {
                    audio::cancel_recording(app.clone()).await.unwrap();
                    None
                };
                io.finish.notify_one();
                let result = retry.await.unwrap();
                assert_eq!(
                    result,
                    if posted {
                        Ok(())
                    } else {
                        Err("Retry discarded".into())
                    }
                );
                assert_eq!(io.posts.load(SeqCst), usize::from(posted));
                assert_eq!(io.copies.load(SeqCst), 0);
                assert_eq!(app.store("transcriptions").unwrap().length(), 1);
                assert_eq!(fixture.path.exists(), !posted);
                if let Some(generation) = newer {
                    assert_eq!(audio::current_recording_generation(), generation);
                    assert_eq!(
                        app.state::<AppState>().get_current_state(),
                        RecordingState::Starting
                    );
                    assert!(!app.state::<AppState>().is_take_cancelled(generation));
                }
            }
        },
    );
}

#[test]
fn an_uncertain_key_never_rearms_paste() {
    run("an_uncertain_key_never_rearms_paste", async {
        for answer in [Ok(Inserted::Copied), Err(PasteError::Failed)] {
            let fixture = Fixture::new();
            let app = fixture.app.handle();
            app.manage(DeliveryIo {
                posted: true,
                ..DeliveryIo::new([answer])
            });
            assert_eq!(
                retry_kept_dictation(app.clone(), fixture.id.clone(), None).await,
                Err("Check the destination before pasting again".into())
            );
            assert!(retry_kept_dictation(app.clone(), fixture.id.clone(), None)
                .await
                .is_err());
            assert_eq!(app.store("transcriptions").unwrap().length(), 1);
            assert!(!fixture.path.exists());
            assert_eq!(app.state::<DeliveryIo>().copies.load(SeqCst), 0);
        }
    });
}

#[test]
fn cancelling_before_dispatch_restores_the_refusal_and_local_choice() {
    run(
        "cancelling_before_dispatch_restores_the_refusal_and_local_choice",
        async {
            let fixture = Fixture::new();
            let app = fixture.app.handle();
            {
                let mut store = STORE.lock().unwrap();
                let recovery = &mut store.clips[0].recovery;
                recovery.retry_failed = false;
                recovery.source_changed = true;
                recovery.set_alternative(Some(("small.en".into(), "whisper".into())));
                store.persist(&fixture.id);
            }
            app.manage(DeliveryIo {
                pause: true,
                ..DeliveryIo::new([Err(PasteError::Discarded)])
            });
            let io = app.state::<DeliveryIo>();
            let retry = tokio::spawn(retry_kept_dictation(
                app.clone(),
                fixture.id.clone(),
                Some("small.en".into()),
            ));
            tokio::time::timeout(Duration::from_secs(5), io.entered.notified())
                .await
                .unwrap();
            assert!(!STORE.lock().unwrap().clips[0].recovery.source_changed);
            audio::cancel_recording(app.clone()).await.unwrap();
            io.finish.notify_one();
            assert_eq!(retry.await.unwrap(), Err("Retry discarded".into()));
            assert_eq!(io.posts.load(SeqCst), 0);
            let store = STORE.lock().unwrap();
            let recovery = &store.clips[0].recovery;
            assert!(recovery.source_changed && !recovery.retry_failed);
            assert_eq!(recovery.delivery_issue, None);
            assert_eq!(recovery.alt_engine_id.as_deref(), Some("small.en"));
            let disk: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&fixture.index).unwrap()).unwrap();
            assert_eq!(disk["recovery"]["source_changed"], true);
            assert_eq!(disk["recovery"]["alt_engine_id"], "small.en");
            assert!(disk["recovery"].get("delivery_issue").is_none());
        },
    );
}

#[test]
fn restart_after_dispatch_never_replays_a_key() {
    run("restart_after_dispatch_never_replays_a_key", async {
        let fixture = Fixture::new();
        let app = fixture.app.handle();
        STORE.lock().unwrap().clips[0].recovery.source_changed = true;
        app.manage(DeliveryIo {
            pause: true,
            ..DeliveryIo::new([Ok(Inserted::Posted)])
        });
        let io = app.state::<DeliveryIo>();
        let retry = tokio::spawn(retry_kept_dictation(app.clone(), fixture.id.clone(), None));
        tokio::time::timeout(Duration::from_secs(5), io.entered.notified())
            .await
            .unwrap();
        let dir = fixture.index.parent().unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&std::fs::read(&fixture.index).unwrap())
                .unwrap()["recovery"]["delivery_issue"],
            "check"
        );
        {
            let mut store = STORE.lock().unwrap();
            store.restart_from_disk(dir);
            let recovery = &store.clips[0].recovery;
            assert!(!recovery.source_changed);
            assert_eq!(recovery.alt_engine_id, None);
            assert_eq!(recovery.delivery_issue, Some(DeliveryIssue::Check));
        }
        io.finish.notify_one();
        assert_eq!(retry.await.unwrap(), Ok(()));
        assert_eq!(
            retry_kept_dictation(app.clone(), fixture.id.clone(), None).await,
            Err("Check the destination before pasting again".into())
        );
        assert_eq!(io.posts.load(SeqCst), 1);
        assert_eq!(app.store("transcriptions").unwrap().length(), 1);
    });
}

#[test]
fn uncertain_dispatch_without_history_keeps_both_warnings_and_never_reposts() {
    run(
        "uncertain_dispatch_without_history_keeps_both_warnings_and_never_reposts",
        async {
            let fixture = Fixture::new();
            let app = fixture.app.handle();
            app.manage(DeliveryIo {
                posted: true,
                ..DeliveryIo::new([Err(PasteError::Failed)])
            });
            let history = app.store("transcriptions").unwrap();
            let path = app.path().app_data_dir().unwrap().join("transcriptions");
            std::fs::create_dir(&path).unwrap();
            assert_eq!(
                retry_kept_dictation(app.clone(), fixture.id.clone(), None).await,
                Err("Check the destination; History failed".into())
            );
            assert_eq!(
                STORE.lock().unwrap().clips[0].recovery.delivery_issue,
                Some(DeliveryIssue::CheckSave)
            );
            std::fs::remove_dir(&path).unwrap();
            STORE
                .lock()
                .unwrap()
                .restart_from_disk(fixture.index.parent().unwrap());
            assert_eq!(
                STORE.lock().unwrap().clips[0].recovery.delivery_issue,
                Some(DeliveryIssue::TranscribeForHistory)
            );
            assert_eq!(app.state::<DeliveryIo>().decodes.load(SeqCst), 1);
            assert_eq!(
                retry_kept_dictation(app.clone(), fixture.id.clone(), None).await,
                Ok(())
            );
            assert_eq!(history.length(), 1);
            assert_eq!(app.state::<DeliveryIo>().posts.load(SeqCst), 1);
            assert_eq!(app.state::<DeliveryIo>().decodes.load(SeqCst), 2);
        },
    );
}

#[test]
fn retry_cancel_owns_the_dispatch_fence_until_the_receipt_seals() {
    run(
        "retry_cancel_owns_the_dispatch_fence_until_the_receipt_seals",
        async {
            use crate::recording::queue::{commit_delivery, latch_cancel, Commit};
            for stage in 0..3 {
                let fixture = Fixture::new();
                let app = fixture.app.handle();
                let state = app.state::<AppState>();
                let lease = admission::admit(app, &fixture.id, false, None).unwrap();
                let generation = lease.generation;
                assert!(crate::recording::queue::stopped(app, generation).is_none());
                if stage > 0 {
                    assert_eq!(commit_delivery(generation), Commit::Paste);
                }
                if stage == 2 {
                    assert!(lease.receipt.seal_dispatch_for_test());
                    lease.receipt.mark_posted_for_test();
                }
                assert_eq!(latch_cancel(&state, generation), stage != 2);
                assert_eq!(state.is_take_cancelled(generation), stage != 2);
                if stage == 2 {
                    assert!(lease.receipt.may_have_posted());
                } else {
                    assert_eq!(commit_delivery(generation), Commit::Cancelled);
                    assert!(!lease.receipt.seal_dispatch_for_test());
                }
            }
        },
    );
}

#[test]
fn delete_and_supersession_fence_the_key_without_waiting_for_the_watcher() {
    run(
        "delete_and_supersession_fence_the_key_without_waiting_for_the_watcher",
        async {
            for replacing in [false, true] {
                let fixture = Fixture::new();
                let app = fixture.app.handle();
                let lease = admission::admit(app, &fixture.id, false, None).unwrap();
                if replacing {
                    let new = publish_start(app);
                    assert_ne!(new, lease.generation);
                    assert!(!app.state::<AppState>().is_take_cancelled(new));
                } else {
                    completion::cancelled(app, Some(lease.generation));
                }
                assert!(!lease.receipt.seal_dispatch_for_test());
            }
        },
    );
}
