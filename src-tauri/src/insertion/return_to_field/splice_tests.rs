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

/// A Chromium or Electron edit control.
fn web() -> Facts<'static> {
    Facts {
        framework: "Chrome",
        class: "",
        ..native()
    }
}

/// `value` with `before|selected` of the selection, written with `text`.
fn write_at(facts: &Facts<'_>, before: &str, selected: &str, after: &str, text: &str) -> Plan {
    let value = utf16(&format!("{before}{selected}{after}"));
    let (before, selected) = (utf16(before), utf16(selected));
    let view = View {
        document: &value,
        selection: Some((&before, &selected)),
    };
    plan(facts, &value, Some(view), text).expect("a safe write")
}

#[test]
fn an_empty_field_takes_the_text_as_it_is() {
    let planned = plan(&native(), &[], None, "Hello there").unwrap();
    assert_eq!(planned.value, utf16("Hello there"));
    assert_eq!(planned.caret, Some(11));
    // A web field too, but its caret is left alone.
    let planned = plan(&web(), &[], None, "Hello").unwrap();
    assert_eq!(planned.value, utf16("Hello"));
    assert_eq!(planned.caret, None);
}

#[test]
fn an_empty_value_over_content_is_not_an_empty_field() {
    let object = utf16("\u{fffc}");
    let view = View {
        document: &object,
        selection: None,
    };
    assert_eq!(plan(&web(), &[], Some(view), "Hello"), None);
}

#[test]
fn text_is_spliced_at_the_caret_with_the_space_a_paste_would_get() {
    let planned = write_at(&native(), "one", "", " three", "two");
    assert_eq!(planned.value, utf16("one two three"));
    assert_eq!(planned.caret, Some(7));
}

#[test]
fn text_replaces_only_the_selection() {
    let planned = write_at(&native(), "keep ", "old", " this", "new");
    assert_eq!(planned.value, utf16("keep new this"));
    assert_eq!(planned.caret, Some(8));
}

#[test]
fn offsets_are_utf16_units() {
    let planned = write_at(&native(), "héllo 😀", "", " 🎉end", "ok");
    assert_eq!(planned.value, utf16("héllo 😀 ok 🎉end"));
    assert_eq!(planned.caret, Some(11));
    let planned = write_at(&native(), "a ", "😀", " b", "🎉");
    assert_eq!(planned.value, utf16("a 🎉 b"));
}

#[test]
fn a_selection_inside_a_surrogate_pair_is_not_written() {
    let value = utf16("a😀b");
    let view = View {
        document: &value,
        selection: Some((&value[..2], &[])),
    };
    assert_eq!(plan(&native(), &value, Some(view), "x"), None);
}

#[test]
fn an_unknown_or_disagreeing_caret_never_touches_text() {
    let value = utf16("draft");
    let other = utf16("draft\n");
    let wrong = utf16("xx");
    for view in [
        None,
        Some(View {
            document: &value,
            selection: None,
        }),
        Some(View {
            document: &other,
            selection: Some((&other[..5], &[])),
        }),
        Some(View {
            document: &value,
            selection: Some((&wrong, &[])),
        }),
        Some(View {
            document: &value,
            selection: Some((&value, &wrong)),
        }),
    ] {
        assert_eq!(plan(&native(), &value, view, "hi"), None, "{view:?}");
    }
}

#[test]
fn only_plain_text_boxes_are_rewritten_when_they_hold_text() {
    let value = utf16("draft");
    let view = Some(View {
        document: &value,
        selection: Some((&value, &[])),
    });
    for (framework, class, safe) in [
        ("Win32", "Edit", true),
        ("WinForm", "WindowsForms10.EDIT.app.0.1", true),
        ("WPF", "TextBox", true),
        ("XAML", "TextBox", true),
        ("Win32", "RICHEDIT50W", false),
        ("WinForm", "WindowsForms10.RichEdit20W.app.0.1", false),
        ("XAML", "RichEditBox", false),
        ("Chrome", "", false),
        ("Gecko", "", false),
        ("", "", false),
    ] {
        let facts = Facts {
            framework,
            class,
            ..native()
        };
        assert_eq!(
            plan(&facts, &value, view, "hi").is_some(),
            safe,
            "{framework} {class}"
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
    let view = View {
        document: &value,
        selection: Some((&value, &[])),
    };
    assert_eq!(plan(&native(), &value, Some(view), "hi"), None);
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
