use std::sync::{Arc, Mutex, MutexGuard};

use super::*;

const CF_DIB: u32 = 8;
const HTML: u32 = 0xC001;
const CLIP: &str = r"C:\Users\a b\clips\audio-clip-ü.wav";

#[derive(Clone, Default, Debug, PartialEq, Eq)]
struct Content {
    formats: Vec<u32>,
    text: Option<String>,
    files: Option<Vec<String>>,
}

fn text(value: &str) -> Content {
    Content {
        formats: vec![CF_UNICODETEXT, CF_LOCALE, CF_TEXT, CF_OEMTEXT],
        text: Some(value.to_string()),
        files: None,
    }
}

fn files(values: &[&str]) -> Content {
    Content {
        formats: vec![CF_HDROP],
        text: None,
        files: Some(values.iter().map(|value| value.to_string()).collect()),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Event {
    OpenRefused,
    /// The clipboard closed for the nth time. In `place`: 1 is the snapshot,
    /// 2 the write, 3 the read-back.
    Closed(u32),
}

type Hook = Box<dyn FnMut(Event, &mut State) + Send>;

#[derive(Default)]
struct State {
    content: Content,
    sequence: u32,
    refuse_opens: u32,
    open: bool,
    opens: u32,
    closes: u32,
    /// Calls that changed, or tried to change, the clipboard.
    writes: Vec<&'static str>,
    fail_formats: bool,
    fail_empty: bool,
    /// How many of the next content writes fail.
    fail_sets: u32,
    frozen_sequence: bool,
    lose_sequence_on_set_files: bool,
}

impl State {
    fn bump(&mut self) {
        if !self.frozen_sequence {
            self.sequence += 1;
        }
    }

    /// Another process replaces the clipboard.
    fn copy(&mut self, content: Content) {
        assert!(!self.open, "nobody else can write while it is open");
        self.content = content;
        self.sequence += 1;
    }
}

#[derive(Clone)]
struct Fake {
    state: Arc<Mutex<State>>,
    hook: Arc<Mutex<Hook>>,
}

impl Fake {
    fn new(content: Content) -> Self {
        let state = State {
            content,
            sequence: 10,
            ..State::default()
        };
        Self {
            state: Arc::new(Mutex::new(state)),
            hook: Arc::new(Mutex::new(Box::new(|_, _| {}))),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn on(&self, hook: impl FnMut(Event, &mut State) + Send + 'static) {
        *self.hook.lock().unwrap() = Box::new(hook);
    }

    fn fire(&self, event: Event) {
        let mut state = self.state();
        (self.hook.lock().unwrap())(event, &mut state);
    }
}

struct Session<'a>(&'a Fake);

impl Drop for Session<'_> {
    fn drop(&mut self) {
        let closes = {
            let mut state = self.0.state();
            state.open = false;
            state.closes += 1;
            state.closes
        };
        self.0.fire(Event::Closed(closes));
    }
}

impl ClipboardSession for Session<'_> {
    fn formats(&mut self) -> Result<Vec<u32>, ()> {
        let state = self.0.state();
        if state.fail_formats {
            return Err(());
        }
        Ok(state.content.formats.clone())
    }

    fn text(&mut self) -> Result<String, ()> {
        self.0.state().content.text.clone().ok_or(())
    }

    fn files(&mut self) -> Result<Vec<String>, ()> {
        self.0.state().content.files.clone().ok_or(())
    }

    fn empty(&mut self) -> Result<(), ()> {
        let mut state = self.0.state();
        state.writes.push("empty");
        if state.fail_empty {
            return Err(());
        }
        state.content = Content::default();
        state.bump();
        Ok(())
    }

    fn set_text(&mut self, value: &str) -> Result<(), ()> {
        let mut state = self.0.state();
        state.writes.push("set_text");
        assert_eq!(state.content, Content::default(), "written without empty");
        if state.fail_sets > 0 {
            state.fail_sets -= 1;
            return Err(());
        }
        state.content = text(value);
        state.bump();
        Ok(())
    }

    fn set_files(&mut self, values: &[String]) -> Result<(), ()> {
        let mut state = self.0.state();
        state.writes.push("set_files");
        assert_eq!(state.content, Content::default(), "written without empty");
        if state.fail_sets > 0 {
            state.fail_sets -= 1;
            return Err(());
        }
        state.content = files(&values.iter().map(String::as_str).collect::<Vec<_>>());
        state.bump();
        if state.lose_sequence_on_set_files {
            state.sequence = 0;
        }
        Ok(())
    }
}

impl ClipboardBackend for Fake {
    type Session<'a> = Session<'a>;

    fn try_open(&self) -> Option<Session<'_>> {
        let refused = {
            let mut state = self.state();
            state.opens += 1;
            assert!(!state.open, "opened twice");
            let refused = state.refuse_opens > 0;
            if refused {
                state.refuse_opens -= 1;
            } else {
                state.open = true;
            }
            refused
        };
        if refused {
            self.fire(Event::OpenRefused);
            return None;
        }
        Some(Session(self))
    }

    fn sequence(&self) -> u32 {
        self.state().sequence
    }
}

struct Placed {
    result: Result<Box<ClipboardFile<Fake>>, String>,
    published: bool,
}

fn run(fake: &Fake) -> Placed {
    let mut published = false;
    let current = || {
        assert!(!fake.state().open, "current() ran with the clipboard open");
        Ok(())
    };
    let result = place(fake.clone(), CLIP, &current, &mut || published = true).map(Box::new);
    Placed { result, published }
}

fn error_of(placed: &Placed) -> &str {
    match &placed.result {
        Ok(_) => panic!("placement should have failed"),
        Err(error) => error,
    }
}

#[test]
fn places_the_clip_then_restores_each_supported_snapshot() {
    let list = [
        r"C:\a b\ü 音.txt",
        r"\\server\share\x.txt",
        r"C:\a b\ü 音.txt",
    ];
    for original in [
        text("hello\r\n🎙️"),
        text(""),
        files(&list),
        Content::default(),
    ] {
        let fake = Fake::new(original.clone());
        let placed = run(&fake);
        assert!(placed.published);
        let clip = placed.result.unwrap();
        assert_eq!(fake.state().content, files(&[CLIP]));
        assert!(clip.owns());
        assert!(clip.restore());
        assert_eq!(fake.state().content, original);
    }
}

#[test]
fn a_clean_placement_reads_nothing_back() {
    let fake = Fake::new(text("old"));
    run(&fake).result.unwrap();
    assert_eq!(fake.state().opens, 2);
}

#[test]
fn contents_that_cannot_be_put_back_are_left_alone() {
    let with = |mut content: Content, format: u32| {
        content.formats.push(format);
        content
    };
    let unsupported = [
        with(text("old"), HTML),
        with(text("old"), CF_DIB),
        with(text("old"), CF_HDROP),
        with(files(&["a"]), HTML),
        with(Content::default(), CF_DIB),
        with(Content::default(), CF_LOCALE),
        files(&[]),
        // Listed, but unreadable.
        with(Content::default(), CF_UNICODETEXT),
        with(Content::default(), CF_HDROP),
    ];
    for original in unsupported {
        let fake = Fake::new(original.clone());
        let placed = run(&fake);
        assert!(error_of(&placed).contains("cannot be safely restored"));
        assert!(!placed.published);
        assert!(fake.state().writes.is_empty(), "{original:?}");
        assert_eq!(fake.state().content, original);
    }
}

#[test]
fn an_unreadable_clipboard_is_never_taken_for_empty() {
    for (refuse_opens, fail_formats) in [(OPEN_ATTEMPTS, false), (0, true)] {
        let fake = Fake::new(Content::default());
        fake.state().refuse_opens = refuse_opens;
        fake.state().fail_formats = fail_formats;
        let placed = run(&fake);
        assert!(error_of(&placed).contains("cannot be safely restored"));
        assert!(fake.state().writes.is_empty());
    }
}

#[test]
fn a_refused_delivery_changes_nothing() {
    let fake = Fake::new(text("old"));
    let result = place(fake.clone(), CLIP, &|| Err("Held".to_string()), &mut || {
        panic!("published")
    });
    assert_eq!(result.err().as_deref(), Some("Held"));
    assert!(fake.state().writes.is_empty());
}

#[test]
fn a_copy_before_the_write_opens_wins() {
    let fake = Fake::new(text("old"));
    fake.on(|event, state| {
        if event == Event::Closed(1) {
            state.copy(text("newer"));
        }
    });
    let placed = run(&fake);
    assert!(error_of(&placed).contains("changed before delivery"));
    assert!(!placed.published);
    assert!(fake.state().writes.is_empty());
    assert_eq!(fake.state().content, text("newer"));
}

#[test]
fn a_foreign_copy_after_the_write_is_never_overwritten() {
    let foreign = [
        files(&[r"C:\other.wav"]),
        files(&[CLIP, r"C:\other.wav"]),
        files(&[]),
        text(CLIP),
    ];
    for newer in foreign {
        let fake = Fake::new(text("old"));
        let copied = newer.clone();
        fake.on(move |event, state| {
            if event == Event::Closed(2) {
                state.copy(copied.clone());
            }
        });
        let placed = run(&fake);
        assert!(error_of(&placed).contains("changed during delivery"));
        assert!(placed.published, "the clip file must outlive this");
        assert_eq!(fake.state().content, newer);
        assert_eq!(fake.state().writes, ["empty", "set_files"]);
    }
}

#[test]
fn our_path_republished_among_other_formats_is_not_adopted() {
    for extra in [CF_UNICODETEXT, HTML] {
        let mut newer = files(&[CLIP]);
        newer.formats.push(extra);
        let fake = Fake::new(text("old"));
        let copied = newer.clone();
        fake.on(move |event, state| {
            if event == Event::Closed(2) {
                state.copy(copied.clone());
            }
        });
        let placed = run(&fake);
        assert!(error_of(&placed).contains("changed during delivery"));
        assert!(placed.published);
        assert_eq!(fake.state().content, newer);
        assert_eq!(fake.state().writes, ["empty", "set_files"]);
    }
}

#[test]
fn a_copy_while_the_write_waits_to_open_wins() {
    let fake = Fake::new(text("old"));
    fake.on(|event, state| {
        if event == Event::OpenRefused {
            state.copy(text("newer"));
        }
    });
    let result = place(
        fake.clone(),
        CLIP,
        &|| {
            fake.state().refuse_opens = 1;
            Ok(())
        },
        &mut || panic!("published"),
    );
    assert!(result.err().unwrap().contains("changed before delivery"));
    assert_eq!(fake.state().opens, 3);
    assert!(fake.state().writes.is_empty());
    assert_eq!(fake.state().content, text("newer"));
}

#[test]
fn a_failed_rollback_still_reports_failure_and_publishes_nothing() {
    for (original, setter) in [(text("old"), "set_text"), (files(&["a"]), "set_files")] {
        let fake = Fake::new(original);
        fake.state().fail_sets = 2;
        let placed = run(&fake);
        assert!(error_of(&placed).contains("file copy failed"));
        assert!(!placed.published);
        assert_eq!(fake.state().writes, ["empty", "set_files", "empty", setter]);
        assert_eq!(fake.state().content, Content::default());
    }
}

#[test]
fn a_bump_on_close_is_accepted_once_our_file_is_read_back() {
    let fake = Fake::new(text("old"));
    fake.on(|event, state| {
        if event == Event::Closed(2) {
            state.sequence += 1;
        }
    });
    let clip = run(&fake).result.unwrap();
    assert_eq!(clip.sequence, fake.state().sequence);
    assert!(clip.owns());
    assert!(clip.restore());
    assert_eq!(fake.state().content, text("old"));
}

#[test]
fn a_sequence_that_cannot_prove_the_write_is_refused() {
    for (frozen, lost) in [(true, false), (false, true)] {
        let fake = Fake::new(text("old"));
        fake.state().frozen_sequence = frozen;
        fake.state().lose_sequence_on_set_files = lost;
        let placed = run(&fake);
        assert!(error_of(&placed).contains("changed during delivery"));
        assert!(placed.published);
    }
}

#[test]
fn an_unknown_sequence_stops_before_any_write() {
    let fake = Fake::new(text("old"));
    fake.state().sequence = 0;
    let placed = run(&fake);
    assert!(error_of(&placed).contains("ownership unavailable"));
    assert!(fake.state().writes.is_empty());
}

#[test]
fn a_clipboard_that_cannot_be_emptied_is_not_written_over() {
    let fake = Fake::new(text("old"));
    fake.state().fail_empty = true;
    let placed = run(&fake);
    assert!(placed.result.is_err());
    assert!(!placed.published);
    assert_eq!(fake.state().writes, ["empty"]);
    assert_eq!(fake.state().content, text("old"));
}

#[test]
fn a_failed_file_write_rolls_back_before_closing() {
    for original in [text("old"), files(&["a", "b"]), Content::default()] {
        let fake = Fake::new(original.clone());
        fake.state().fail_sets = 1;
        let restored = original.clone();
        fake.on(move |event, state| {
            if event == Event::Closed(2) {
                assert_eq!(state.content, restored);
            }
        });
        let placed = run(&fake);
        assert!(error_of(&placed).contains("file copy failed"));
        assert!(!placed.published);
        assert_eq!(fake.state().content, original);
        assert_eq!(fake.state().closes, 2);
    }
}

#[test]
fn a_clipboard_stuck_busy_after_the_write_keeps_the_file_referenced() {
    let fake = Fake::new(text("old"));
    fake.on(|event, state| {
        if event == Event::Closed(2) {
            state.sequence += 1;
            state.refuse_opens = OPEN_ATTEMPTS;
        }
    });
    let placed = run(&fake);
    assert!(placed.result.is_err());
    assert!(placed.published);
    assert_eq!(fake.state().content, files(&[CLIP]));
}

#[test]
fn busy_opens_are_retried_a_bounded_number_of_times() {
    for (busy, succeeds) in [(OPEN_ATTEMPTS - 1, true), (OPEN_ATTEMPTS, false)] {
        let fake = Fake::new(text("old"));
        fake.on(move |event, state| {
            if event == Event::Closed(1) {
                state.refuse_opens = busy;
            }
        });
        let placed = run(&fake);
        assert_eq!(placed.result.is_ok(), succeeds);
        assert_eq!(placed.published, succeeds);
        assert_eq!(fake.state().opens, 1 + OPEN_ATTEMPTS);
    }
}

#[test]
fn restore_gives_up_on_a_busy_clipboard() {
    let fake = Fake::new(text("old"));
    let clip = run(&fake).result.unwrap();
    fake.state().refuse_opens = OPEN_ATTEMPTS;
    assert!(!clip.restore());
    assert_eq!(fake.state().content, files(&[CLIP]));
}

#[test]
fn a_copy_while_restore_waits_to_open_is_kept() {
    let fake = Fake::new(text("old"));
    let clip = run(&fake).result.unwrap();
    fake.state().refuse_opens = 1;
    fake.state().writes.clear();
    fake.on(|event, state| {
        if event == Event::OpenRefused {
            state.copy(text("newer"));
        }
    });
    assert!(!clip.restore());
    assert!(fake.state().writes.is_empty());
    assert_eq!(fake.state().content, text("newer"));
}

#[test]
fn the_same_clip_copied_again_is_no_longer_ours() {
    let fake = Fake::new(text("old"));
    let clip = run(&fake).result.unwrap();
    fake.state().copy(files(&[CLIP]));
    fake.state().writes.clear();
    assert!(!clip.owns());
    assert!(!clip.restore());
    assert!(fake.state().writes.is_empty());
}
