use super::*;

fn utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// A single-line WinForms text box.
fn native() -> Facts<'static> {
    Facts {
        same_field: true,
        password: false,
        read_only: false,
        enabled: true,
        edit_control: true,
        framework: "WinForm",
        class: "WindowsForms10.EDIT.app.0.1",
        multiline_window: false,
    }
}

fn framework(framework: &'static str, class: &'static str) -> Facts<'static> {
    Facts {
        framework,
        class,
        ..native()
    }
}

/// `before|selected|after`, with `selected` selected, written with `text`.
fn write_at(before: &str, selected: &str, after: &str, text: &str) -> Plan {
    let value = utf16(&format!("{before}{selected}{after}"));
    let start = utf16(before).len();
    let end = start + utf16(selected).len();
    plan(&native(), &value, Some((start, end)), text).expect("a safe write")
}

#[test]
fn an_empty_native_text_box_takes_the_text_as_it_is() {
    let planned = plan(&native(), &[], None, "Hello there").unwrap();
    assert_eq!(planned.value, utf16("Hello there"));
    assert_eq!(planned.caret, Some(11));
    // WPF and XAML boxes have no edit window to place a caret in.
    for framework_id in ["WPF", "XAML"] {
        let planned = plan(&framework(framework_id, "TextBox"), &[], None, "Hello").unwrap();
        assert_eq!(planned.value, utf16("Hello"));
        assert_eq!(planned.caret, None);
    }
}

/// A rich editor reads back a set value that its app never receives.
#[test]
fn web_and_unknown_fields_are_never_written_even_when_empty() {
    for (framework_id, class) in [
        ("Chrome", ""),
        ("Chrome", "Edit"),
        ("Gecko", ""),
        ("", ""),
        ("Win32", "RICHEDIT50W"),
        ("WinForm", "WindowsForms10.RichEdit20W.app.0.1"),
        ("XAML", "RichEditBox"),
    ] {
        let facts = framework(framework_id, class);
        assert_eq!(
            plan(&facts, &[], None, "hi"),
            None,
            "{framework_id} {class}"
        );
        let value = utf16("draft");
        assert_eq!(plan(&facts, &value, Some((5, 5)), "hi"), None);
    }
}

#[test]
fn only_an_edit_window_is_rewritten_when_it_holds_text() {
    let value = utf16("draft");
    for (framework_id, class, safe) in [
        ("Win32", "Edit", true),
        ("WinForm", "WindowsForms10.EDIT.app.0.1", true),
        ("WPF", "TextBox", false),
        ("XAML", "TextBox", false),
    ] {
        let facts = framework(framework_id, class);
        assert_eq!(
            plan(&facts, &value, Some((5, 5)), "hi").is_some(),
            safe,
            "{framework_id} {class}"
        );
    }
}

#[test]
fn text_is_spliced_at_the_caret_with_the_space_a_paste_would_get() {
    let planned = write_at("one", "", " three", "two");
    assert_eq!(planned.value, utf16("one two three"));
    assert_eq!(planned.caret, Some(7));
}

#[test]
fn text_replaces_only_the_selection() {
    let planned = write_at("keep ", "old", " this", "new");
    assert_eq!(planned.value, utf16("keep new this"));
    assert_eq!(planned.caret, Some(8));
}

#[test]
fn offsets_are_utf16_units() {
    let planned = write_at("héllo 😀", "", " 🎉end", "ok");
    assert_eq!(planned.value, utf16("héllo 😀 ok 🎉end"));
    assert_eq!(planned.caret, Some(11));
    let planned = write_at("a ", "😀", " b", "🎉");
    assert_eq!(planned.value, utf16("a 🎉 b"));
}

#[test]
fn an_unknown_or_impossible_selection_never_touches_text() {
    let value = utf16("a😀b");
    for selection in [
        None,
        Some((3, 1)), // Backwards.
        Some((0, 5)), // Past the end.
        Some((5, 5)), // Past the end.
        Some((2, 2)), // Inside the surrogate pair.
        Some((0, 2)), // Ends inside it.
    ] {
        assert_eq!(
            plan(&native(), &value, selection, "x"),
            None,
            "{selection:?}"
        );
    }
}

#[test]
fn protected_fields_are_never_written() {
    let base = native();
    for facts in [
        Facts {
            password: true,
            ..base
        },
        Facts {
            read_only: true,
            ..base
        },
        Facts {
            enabled: false,
            ..base
        },
        Facts {
            same_field: false,
            ..base
        },
        Facts {
            edit_control: false,
            ..base
        },
        Facts {
            multiline_window: true,
            ..base
        },
    ] {
        assert_eq!(plan(&facts, &[], None, "hi"), None, "{facts:?}");
    }
}

#[test]
fn line_breaks_and_oversized_values_are_left_to_the_paste() {
    assert_eq!(plan(&native(), &[], None, "one\ntwo"), None);
    assert_eq!(plan(&native(), &[], None, ""), None);
    let value = vec![u16::from(b'a'); MAX_VALUE + 1];
    assert_eq!(plan(&native(), &value, Some((0, 0)), "hi"), None);
}

#[test]
fn only_a_matching_read_back_counts_as_written() {
    let (before, planned, other) = (utf16("a"), utf16("a b"), utf16("a bb"));
    let judge = |failed, after| outcome(failed, &before, &planned, after);
    assert_eq!(judge(None, Some(&planned)), Outcome::Written);
    assert_eq!(judge(Some(0x8013_1505), Some(&planned)), Outcome::Written);
    assert_eq!(judge(None, Some(&before)), Outcome::Unconfirmed);
    assert_eq!(judge(None, Some(&other)), Outcome::Unconfirmed);
    assert_eq!(judge(None, None), Outcome::Unconfirmed);
}

/// Another route writes the text only after `Untouched`: anything less than
/// a refusal with the old value still there could write it twice.
#[test]
fn only_a_refusal_that_changed_nothing_is_tried_another_way() {
    let (before, planned) = (utf16("a"), utf16("a b"));
    let judge = |code, after| outcome(Some(code), &before, &planned, after);
    assert_eq!(judge(0x8007_0005, Some(&before)), Outcome::Untouched);
    assert_eq!(judge(0x8013_1505, Some(&before)), Outcome::Unconfirmed); // Timeout.
    assert_eq!(judge(0x8000_4005, Some(&before)), Outcome::Unconfirmed); // E_FAIL.
    assert_eq!(judge(0x8007_0005, None), Outcome::Unconfirmed);
}
