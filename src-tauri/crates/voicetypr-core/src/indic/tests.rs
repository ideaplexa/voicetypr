use super::*;

fn native() -> IndicOutputRule {
    IndicOutputRule {
        punctuation: IndicPunctuation::Native,
        numerals: IndicNumerals::Native,
        ..Default::default()
    }
}

#[test]
fn fixtures_and_idempotence() {
    let latin = IndicOutputRule {
        punctuation: IndicPunctuation::FullStop,
        numerals: IndicNumerals::Latin,
        ..Default::default()
    };
    for (code, rule, input, expected) in [
        (
            "bn-BD",
            native(),
            "আজ 12টা মিটিং. API v2.1 ঠিক আছে.",
            "আজ ১২টা মিটিং। API v2.1 ঠিক আছে।",
        ),
        ("bn_IN", native(), "দাম 3.14 টাকা.", "দাম ৩.১৪ টাকা।"),
        ("bn", latin, "মোট ০০৭ টাকা।", "মোট 007 টাকা."),
        (
            "hi_IN",
            native(),
            "आज 25 लोग हैं. GPT-4 और React18 तैयार हैं.",
            "आज २५ लोग हैं। GPT-4 और React18 तैयार हैं।",
        ),
        (
            "UR-pk",
            native(),
            "آج 12 لوگ ہیں. API v2.1 تیار ہے.",
            "آج ۱۲ لوگ ہیں۔ API v2.1 تیار ہے۔",
        ),
        ("ur", latin, "قیمت ۳٫۱۴ ہے۔", "قیمت 3٫14 ہے."),
        (
            "bn",
            native(),
            "Dr. A. Khan বললেন... ঠিক আছে.",
            "Dr. A. Khan বললেন... ঠিক আছে।",
        ),
        (
            "bn",
            native(),
            "user2@example.com https://x.io/v2?q=3 report2.pdf foo_42 15 দিন.",
            "user2@example.com https://x.io/v2?q=3 report2.pdf foo_42 ১৫ দিন।",
        ),
        (
            "bn",
            native(),
            "`let x = 42;` আর 7 দিন.",
            "`let x = 42;` আর ৭ দিন।",
        ),
        (
            "bn",
            native(),
            "ড. e.g. “হ্যাঁ.” (শেষ.) ঠিক । ॥ ؟",
            "ড. e.g. “হ্যাঁ।” (শেষ।) ঠিক। ॥ ؟",
        ),
        (
            "hi",
            native(),
            "1. ₹-1,002.50 15% 12345678 @dev2 #v3",
            "1. ₹-१,००२.५० १५% 12345678 @dev2 #v3",
        ),
        (
            "bn",
            native(),
            "x = 42.\n```rs\n42.\n```\n7 দিন.",
            "x = 42.\n```rs\n42.\n```\n৭ দিন।",
        ),
        (
            "hi",
            native(),
            "/tmp/12.txt C:\\test2 10.8.2 127.0.0.1 2001:db8:0:0:0:0:2:1 MP3 x86 12/05/2026 7",
            "/tmp/12.txt C:\\test2 10.8.2 127.0.0.1 2001:db8:0:0:0:0:2:1 MP3 x86 १२/०५/२०२६ ७",
        ),
    ] {
        let lang = Language::from_language_code(code).unwrap();
        assert_eq!(enforce(input, lang, rule, &[], None), expected);
        assert_eq!(enforce(expected, lang, rule, &[], None), expected);
    }
    assert_eq!(
        enforce(
            "Project 12 আর 7",
            Language::Bn,
            native(),
            &["Project 12".into()],
            None
        ),
        "Project 12 আর ৭"
    );
}

#[test]
fn spaced_digit_full_stops_do_not_slice_multibyte_digits() {
    for (language, input) in [(Language::Bn, "১ ."), (Language::Hi, "१ .")] {
        assert_eq!(enforce(input, language, native(), &[], None), input);
    }
    assert_eq!(
        enforce("আজ ১ .", Language::Bn, native(), &[], None),
        "আজ ১।"
    );
    assert_eq!(
        enforce("आज १ .", Language::Hi, native(), &[], None),
        "आज १।"
    );
}

#[test]
fn restore_only_uniform_flips() {
    let restore =
        |before, after| enforce(after, Language::Bn, Default::default(), &[], Some(before));
    assert_eq!(
        restore("API v2.1 মোট ৭।", "API v2.1 মোট 7."),
        "API v2.1 মোট ৭।"
    );
    assert_eq!(restore("মোট 7.", "মোট ৭।"), "মোট 7.");
    assert_eq!(restore("মোট 7। আর ৮.", "মোট ৭। আর ৮।"), "মোট ৭। আর ৮।");
}
