use super::*;

/// The built-in model's guard, the strictest; hosted cases say so.
fn check(input: &str, output: &str) -> Result<(), OutputGuardReason> {
    super::check(input, output, Author::BuiltIn)
}

#[test]
fn signals_are_new_case_insensitive_and_whitespace_normalized() {
    for signal in META_SIGNALS {
        assert_eq!(check("hello", signal), Err(OutputGuardReason::MetaReply));
        assert!(check(signal, signal).is_ok());
    }
    assert!(check("I CANNOT\n join the call.", "I cannot join the call.").is_ok());
    assert_eq!(
        check("hello", "I'm ready to\nclean up voice dictation."),
        Err(OutputGuardReason::MetaReply)
    );
}
#[test]
fn overlap_and_unicode_expansion_boundaries() {
    assert!(check("can you send the draft", "Can you send the draft?").is_ok());
    assert_eq!(
        check("translate this to French", "Bonjour."),
        Err(OutputGuardReason::Answered)
    );
    assert_eq!(
        check("hello", &"é".repeat(34)),
        Err(OutputGuardReason::ChangedContent)
    );
    assert_eq!(
        check("hello", &"é".repeat(35)),
        Err(OutputGuardReason::Answered)
    );
    assert_eq!(
        check("please send draft tomorrow", "Send draft."),
        Err(OutputGuardReason::ChangedContent)
    );
    assert_eq!(
        check("please send draft tomorrow", "Draft."),
        Err(OutputGuardReason::Answered)
    );
}

#[test]
fn a_known_term_may_only_replace_the_words_it_was_misheard_as() {
    let (said, fixed) = ("check the cube cuttle config", "Check the kubectl config.");
    assert_eq!(check(said, fixed), Err(OutputGuardReason::ChangedContent));
    assert!(check_with_terms(said, fixed, false, "kubectl, Voicetypr", Author::Hosted).is_ok());
    assert_eq!(
        check_with_terms(
            "call me tomorrow",
            "Call me tomorrow, Voicetypr.",
            false,
            "Voicetypr",
            Author::Hosted,
        ),
        Err(OutputGuardReason::ChangedContent)
    );
    assert_eq!(
        check_with_terms(
            "the package for alice arrives friday",
            "The package arrives Monday.",
            false,
            "Monday",
            Author::Hosted,
        ),
        Err(OutputGuardReason::ChangedContent)
    );
    assert_eq!(
        check_with_terms(
            "The report goes to Alice",
            "The report goes to Bob and Charlie.",
            false,
            "Bob, Charlie",
            Author::Hosted,
        ),
        Err(OutputGuardReason::ChangedContent)
    );
}

#[test]
fn meaning_changes_beside_other_scripts_cues_numbers_and_joins_are_rejected() {
    for (said, written) in [
        (
            "we are meeting Alice in 東京 tomorrow",
            "We are meeting Bob in 東京 tomorrow.",
        ),
        (
            "João vai dizer que Lucas roubou dinheiro",
            "Lucas roubou dinheiro.",
        ),
        ("I ordered 3 boxes", "I ordered three boxes and diamonds."),
        (
            "Camila y Sebastien tenían doscientos libros",
            "Tenían 200 libros.",
        ),
        ("we need Alice sorry Ed tomorrow", "We need tomorrow."),
        (
            "we are a part of the family",
            "We are apart from the family.",
        ),
        ("the order AB123 is ready", "The order CD123 is ready."),
        ("necesito dos paquetes", "Necesito paquetes."),
    ] {
        assert_eq!(
            check(said, written),
            Err(OutputGuardReason::ChangedContent),
            "{said}"
        );
    }
    assert_eq!(
        check("Müller no bebe café", "Müller bebe café."),
        Err(OutputGuardReason::ChangedNegation)
    );
}

#[test]
fn corrections_contractions_and_numbers_written_as_digits_pass() {
    for (said, written) in [
        ("we need Alice sorry Ed", "We need Ed."),
        ("we use Gitlab sorry Chat GPT", "We use ChatGPT."),
        ("vou na terça quer dizer na quarta", "Vou na quarta."),
        ("She'd call tomorrow", "She would call tomorrow."),
        ("I haven't called Alice", "I have not called Alice."),
        ("no dobra, wpisz hasło", "Dobra, wpisz hasło."),
        ("born in the XIX century", "Born in the 19th century."),
        (
            "wir brauchen einundzwanzig Stühle",
            "Wir brauchen 21 Stühle.",
        ),
        (
            "het waren veertigduizend mensen",
            "Het waren 40.000 mensen.",
        ),
        ("nel milleottocento", "Nel 1800."),
        (
            "we are meeting Alice in 東京 tomorrow",
            "We are meeting Alice in 東京 tomorrow.",
        ),
    ] {
        assert!(check(said, written).is_ok(), "{said}");
    }
}

#[test]
fn a_cleanup_that_changes_what_was_said_is_rejected_with_its_cause() {
    assert_eq!(
        check(
            "we need 1663 units by friday",
            "We need 1664 units by Friday."
        ),
        Err(OutputGuardReason::ChangedNumber)
    );
    assert_eq!(
        check("i do not want the blue one", "I want the blue one."),
        Err(OutputGuardReason::ChangedNegation)
    );
    assert_eq!(
        check("das ist nicht gut", "Das ist gut."),
        Err(OutputGuardReason::ChangedNegation)
    );
    for (input, output, reason) in [
        (
            "2 adults and 3 children are coming",
            "3 adults and 2 children are coming.",
            OutputGuardReason::ChangedNumber,
        ),
        (
            "2 adults 3 children and 1 infant",
            "3 adults and 2 children.",
            OutputGuardReason::ChangedNumber,
        ),
        (
            "call 911 now",
            "Call now.",
            OutputGuardReason::ChangedNumber,
        ),
        (
            "the wait is 5 minutes",
            "The wait is several minutes.",
            OutputGuardReason::ChangedNumber,
        ),
        (
            "call 911 reset the alarm",
            "Call, reset the alarm.",
            OutputGuardReason::ChangedNumber,
        ),
        (
            "schedule 5 IV bags",
            "Schedule IV bags.",
            OutputGuardReason::ChangedNumber,
        ),
        (
            "the invoice is 2,450 euros and due at 5",
            "The invoice is due soon.",
            OutputGuardReason::ChangedNumber,
        ),
        (
            "never surrender",
            "Surrender.",
            OutputGuardReason::ChangedNegation,
        ),
        (
            "i do not actually agree",
            "I do actually agree.",
            OutputGuardReason::ChangedNegation,
        ),
        (
            "yo no envío el informe",
            "Envío el informe.",
            OutputGuardReason::ChangedNegation,
        ),
        (
            "o posto no. 42 não abre",
            "O posto No. 42 abre.",
            OutputGuardReason::ChangedNegation,
        ),
    ] {
        assert_eq!(check(input, output), Err(reason), "{output}");
    }
    assert_eq!(
        check(
            "the meeting is on monday and the report is due on friday",
            "Das Treffen ist am Montag und der Bericht ist am Freitag fällig."
        ),
        Err(OutputGuardReason::ChangedLanguage)
    );
}

#[test]
fn clean_tightening_of_casual_multi_sentence_dictation_passes() {
    let said = "I'm testing how good it would be like using my clean things. Um, I'm not sure, but let's see. It should be really good or something like that. But yeah, let's see, let's see, man.";
    let cleaned = "I'm testing how good it would be using my clean things. I'm not sure, but let's see. It should be really good. Let's see.";
    assert!(check_with_terms(said, cleaned, false, "", Author::Hosted).is_ok());
    assert!(check_with_terms(
        "But yeah, let's see, let's see.",
        "Let's see.",
        false,
        "",
        Author::Hosted,
    )
    .is_ok());
    assert!(check_with_terms(
        "Can you believe this? I honestly thought it would work, but anyway let's try again.",
        "Can you believe this? I thought it would work, but let's try again.",
        false,
        "",
        Author::Hosted,
    )
    .is_ok());
    assert!(check_with_terms(
        "We could try one of those tools or things like that.",
        "We could try one of those tools.",
        false,
        "",
        Author::Hosted,
    )
    .is_ok());
}

#[test]
fn hedge_exceptions_do_not_excuse_substantive_losses_or_inventions() {
    for (said, written) in [
        ("the man called tomorrow", "The called tomorrow."),
        ("i need something tomorrow", "I need tomorrow."),
        ("the right answer matters", "The answer matters."),
        ("the things matter", "The matter."),
        ("Turn right.", "Turn."),
        ("He is the right man.", "He is the right."),
        ("bring the things", "Bring."),
    ] {
        assert_eq!(
            check(said, written),
            Err(OutputGuardReason::ChangedContent),
            "{said}"
        );
    }
    assert_eq!(
        check("we met yesterday", "We met yesterday, man."),
        Err(OutputGuardReason::ChangedContent)
    );
}

#[test]
fn only_standalone_questions_use_answer_detection() {
    assert_eq!(
        check("What time is it?", "It is 3 PM."),
        Err(OutputGuardReason::Answered)
    );
    assert_eq!(
        check("What is 3.5 times 2?", "It is 7."),
        Err(OutputGuardReason::Answered)
    );
    assert!(check_with_terms(
        "What time is it? Actually, don't answer that, I was just thinking out loud.",
        "What time is it? Don't answer that, I was just thinking out loud.",
        false,
        "",
        Author::Hosted,
    )
    .is_ok());
}

#[test]
fn a_multi_sentence_take_may_not_answer_its_final_question() {
    assert_eq!(
        check_with_terms(
            "We need approval. Can we ship?",
            "We need approval. Yeah, we can ship.",
            false,
            "",
            Author::Hosted,
        ),
        Err(OutputGuardReason::Answered)
    );
    assert_eq!(
        check_with_terms(
            "We need approval. Can we ship?",
            "We need approval. Yes. Can we ship?",
            false,
            "",
            Author::Hosted,
        ),
        Err(OutputGuardReason::Answered)
    );
    assert_eq!(
        check_with_terms(
            "Why? That's nonsense, let's try again.",
            "Why? That's nonsense. Let's try again.",
            false,
            "",
            Author::Hosted,
        ),
        Ok(())
    );
    assert_eq!(
        check_with_terms(
            "We need approval. Can you just send it?",
            "We need approval. Can you send it?",
            false,
            "",
            Author::Hosted,
        ),
        Ok(()),
        "ordinary cleanup may drop a spoken hedge without being mistaken for an answer"
    );
}

#[test]
fn formatting_a_cleanup_does_is_not_a_change_of_meaning() {
    for (input, output) in [
        ("it costs 1,000 dollars", "It costs 1000 dollars."),
        ("we sold four hundred of them", "We sold 400 of them."),
        ("i have 3 cats", "I have three cats."),
        ("ich komme um 21 uhr", "Ich komme um einundzwanzig Uhr."),
        ("born in the 19 century", "Born in the XIX century."),
        ("call 911 no wait call me", "Call me."),
        ("it was my 1st day", "It was my first day."),
        ("c'est le 2e étage", "C'est le deuxième étage."),
        (
            "die rechnung kostet 30 euro",
            "Die Rechnung kostet dreißig Euro.",
        ),
        (
            "die rechnung kostet 30 euro",
            "Die Rechnung kostet dreissig Euro.",
        ),
        ("1. apples\n2. pears", "- Apples\n- Pears"),
        ("no dobra wpisz hasło", "Dobra, wpisz hasło."),
        ("i don't think so", "I dont think so."),
        ("es gibt keine zeit", "Es gibt keine Zeit."),
        ("um so the the plan is fine", "So the plan is fine."),
        (
            "let us meet tuesday no wait wednesday",
            "Let us meet Wednesday.",
        ),
        ("we need 3 boxes no wait 4 boxes", "We need 4 boxes."),
        ("no no no that is wrong", "No, that is wrong."),
        ("package number 42 arrived", "Package No. 42 arrived."),
        ("it costs 1\u{202f}000 euros", "It costs 1000 euros."),
        ("suite 4 123 main street", "Suite 4, 123 Main Street."),
        (
            "i can join on monday no thursday",
            "I can join on Thursday.",
        ),
        ("i said um no to the proposal", "I said no to the proposal."),
    ] {
        assert_eq!(check(input, output), Ok(()), "{output}");
    }
}

#[test]
fn a_translation_may_change_the_language() {
    assert_eq!(
        check_with_terms(
            "the meeting is on monday and the report is due on friday",
            "Das Treffen ist am Montag und der Bericht ist am Freitag fällig.",
            true,
            "",
            Author::Hosted,
        ),
        Ok(())
    );
}

#[test]
fn a_sentence_end_the_speaker_made_stays_where_it_was() {
    assert_eq!(
        check(
            "Check the boiler. If it reads below one bar top it up.",
            "Check the boiler if it reads below one bar. Top it up.",
        ),
        Err(OutputGuardReason::ChangedSentences)
    );
    assert_eq!(
        check(
            "Check the boiler. if it reads below one bar top it up",
            "Check the boiler if it reads below one bar. Top it up.",
        ),
        Err(OutputGuardReason::ChangedSentences)
    );
    assert_eq!(
        check(
            "check the boiler. if it reads below one bar top it up",
            "Check the boiler if it reads below one bar. Top it up.",
        ),
        Err(OutputGuardReason::ChangedSentences)
    );
    for (input, output) in [
        (
            "Check the boiler. If it reads below one bar, top it up.",
            "Check the boiler. If it reads below one bar, top it up.",
        ),
        ("Er kam. Sie ging.", "Er kam, sie ging."),
        (
            "Plants exhale. That is breathe out.",
            "Plants exhale (that is, breathe out).",
        ),
        (
            "Journalists publish photos, etc. of suspects.",
            "Journalists publish photos etc of suspects.",
        ),
        ("Meet on Monday. No wait. Tuesday.", "Meet on Tuesday."),
    ] {
        assert_eq!(check(input, output), Ok(()), "{output}");
    }
}

#[test]
fn a_new_sentence_end_needs_one_the_speaker_made_or_a_correction() {
    for input in [
        "pick them up on saturday if they are ready the assistant said",
        "send the report to anna then book the room for friday",
        "Send the report to Anna, then book the room for Friday.",
        "Check the boiler. 2. Top it up.",
    ] {
        let output = input
            .replacen(" if", ". If", 1)
            .replacen(" then", ". Then", 1)
            .replacen(",. Then", ". Then", 1)
            .replacen("boiler. 2.", "boiler 2.", 1);
        assert_eq!(
            check(input, &output),
            Err(OutputGuardReason::ChangedSentences),
            "{output}"
        );
    }
    for (input, output) in [
        (
            "meet on monday no wait tuesday then call ben",
            "Meet on Tuesday, then call Ben.",
        ),
        ("thanks see you tomorrow", "Thanks, see you tomorrow."),
        (
            "we meet friday period we agreed",
            "We meet Friday. We agreed.",
        ),
        (
            "shopping list rice lentils and onions",
            "Shopping list:\n- Rice\n- Lentils\n- Onions",
        ),
    ] {
        assert_eq!(check(input, output), Ok(()), "{output}");
    }
}

#[test]
fn a_hosted_model_may_add_sentence_ends_but_not_move_the_speakers() {
    let hosted = |input: &str, output: &str| super::check(input, output, Author::Hosted);
    let long = "we start at nine and anna brings the slides ".repeat(8);
    let split = long.trim_end().replacen("slides we", "slides. We", 3);
    assert_eq!(
        check(&long, &split),
        Err(OutputGuardReason::ChangedSentences)
    );
    assert_eq!(hosted(&long, &split), Ok(()));
    assert_eq!(
        hosted(
            "please find the draft attached let me know if anything needs changing",
            "Please find the draft attached. Let me know if anything needs changing.",
        ),
        Ok(())
    );
    assert_eq!(
        hosted(
            "Check the boiler. If it reads below one bar top it up.",
            "Check the boiler if it reads below one bar. Top it up.",
        ),
        Err(OutputGuardReason::ChangedSentences)
    );
    assert_eq!(
        hosted(
            "my tasks are review the draft test the export and update the notes",
            "My tasks are review, the draft test, the export and update the notes.",
        ),
        Err(OutputGuardReason::ChangedSentences)
    );
}

#[test]
fn hosted_new_sentence_end_is_checked() {
    let hosted = |input: &str, output: &str| super::check(input, output, Author::Hosted);
    assert_eq!(
        hosted(
            "If the build fails, we roll back tonight and tell the team.",
            "If the build fails. We roll back tonight and tell the team.",
        ),
        Err(OutputGuardReason::ChangedSentences)
    );
    assert_eq!(
        hosted(
            "the build failed we roll back tonight",
            "The build failed. We roll back tonight.",
        ),
        Ok(())
    );
}

#[test]
fn hosted_restored_short_word_is_still_accepted() {
    // Deliberately allowed: rejecting added one- and two-letter words cost
    // 8 useful outputs on each of two real-speech banks (DEV 450 and the
    // 419 fresh sentence-start takes) and caught no critical edit that the
    // comma rule above does not already catch (VOIC-34 Part R).
    assert_eq!(
        super::check(
            "Please send it them before the meeting.",
            "Please send it to them before the meeting.",
            Author::Hosted,
        ),
        Ok(())
    );
}

#[test]
fn hosted_period_weakened_to_comma_is_still_accepted() {
    // Deliberately allowed: rejecting a speaker's period turned into a comma
    // cost 4 useful outputs on DEV 450 (fragments merged back into their
    // sentence) and caught no critical edit that the comma rule above does
    // not already catch (VOIC-34 Part R).
    assert_eq!(
        super::check(
            "We agreed on the plan. Because the budget is fixed.",
            "We agreed on the plan, because the budget is fixed.",
            Author::Hosted,
        ),
        Ok(())
    );
}

#[test]
fn list_commas_may_not_regroup_the_items() {
    assert_eq!(
        check(
            "my tasks are review the draft test the export and update the notes",
            "My tasks are review, the draft test, the export and update the notes.",
        ),
        Err(OutputGuardReason::ChangedSentences)
    );
    assert_eq!(
        check(
            "my tasks are review the final release candidate test the export and update the notes",
            "My tasks are review, the final release candidate test, the export and update the notes.",
        ),
        Err(OutputGuardReason::ChangedSentences)
    );
    assert_eq!(
        check(
            "three things fix the header check the footer and remove the banner",
            "Three things fix: the header, check the footer and remove the banner.",
        ),
        Err(OutputGuardReason::ChangedSentences)
    );
    for (input, output) in [
        (
            "my tasks are review the draft test the export and update the notes",
            "My tasks are: review the draft, test the export and update the notes.",
        ),
        (
            "i need a charger a notebook and a pen",
            "I need a charger, a notebook and a pen.",
        ),
        (
            "quick update the export works but search is still broken",
            "Quick update: the export works, but search is still broken.",
        ),
        (
            "in berlin das eine der größten städte deutschlands ist gibt es viele museen und galerien",
            "In Berlin, das eine der größten Städte Deutschlands ist, gibt es viele Museen und Galerien.",
        ),
        (
            "in vielen anderen städten und im rest der welt besonders in polen wurden ähnliche einrichtungen installiert die von menschen gesehen wurden",
            "In vielen anderen Städten und im Rest der Welt, besonders in Polen, wurden ähnliche Einrichtungen installiert, die von Menschen gesehen wurden.",
        ),
    ] {
        assert_eq!(check(input, output), Ok(()), "{output}");
    }
}

#[test]
fn code_switching_survives_and_its_words_are_not_translated() {
    assert_eq!(
        check(
            "the demo went fine pero the export failed",
            "The demo went fine but the export failed.",
        ),
        Err(OutputGuardReason::ChangedLanguage)
    );
    assert_eq!(
        check(
            "el cambio es bueno y el siguiente es malo",
            "El cambio es bueno and el siguiente es malo.",
        ),
        Err(OutputGuardReason::ChangedLanguage)
    );
    assert_eq!(
        check(
            "the demo went fine pero the export failed",
            "The demo went fine, pero the export failed.",
        ),
        Ok(())
    );
}

#[test]
fn small_words_that_carry_meaning_may_not_vanish() {
    for (input, output) in [
        (
            "run rm dash rf on the build folder",
            "Run rm dash on the build folder.",
        ),
        (
            "send the lengthy recap no just the brief recap",
            "Send the brief recap.",
        ),
        (
            "we are missing two invoices from march",
            "There are missing two invoices from March.",
        ),
        (
            "we saw a moose near the cabin",
            "We saw a moise near the cabin.",
        ),
        ("the upload failed", "The upload failed. The upload failed."),
        (
            "run rm-rf on the build folder",
            "Run rm on the build folder.",
        ),
        ("run -rf on the build folder", "Run on the build folder."),
        (
            "just send the lengthy recap no just the brief recap",
            "Just send the brief recap.",
        ),
    ] {
        assert_eq!(
            check(input, output),
            Err(OutputGuardReason::ChangedContent),
            "{output}"
        );
    }
    for (input, output) in [
        (
            "run rm dash rf on the build folder",
            "Run rm dash rf on the build folder.",
        ),
        (
            "send the lengthy recap no just the brief recap",
            "Send just the brief recap.",
        ),
        (
            "just send the lengthy recap no just the brief recap",
            "Send just the brief recap.",
        ),
        (
            "a gente se vê na terça não quer dizer na quarta",
            "A gente se vê na quarta.",
        ),
        (
            "el portero puede abrir a las diez y media no perdón a las ocho y media",
            "El portero puede abrir a las ocho y media.",
        ),
        ("so um the upload failed again", "The upload failed again."),
        (
            "prides have 1 to 3 males and 30 females",
            "Prides have one to three males and thirty females.",
        ),
    ] {
        assert_eq!(check(input, output), Ok(()), "{output}");
    }
}

#[test]
fn long_text_without_a_sentence_end_is_not_polished() {
    let words = |n: usize| vec!["word"; n].join(" ");
    assert!(!long_unpunctuated(&words(LONG_UNPUNCTUATED_WORDS)));
    assert!(long_unpunctuated(&words(LONG_UNPUNCTUATED_WORDS + 1)));
    assert!(!long_unpunctuated(&format!("{}. {}", words(40), words(40))));
    assert!(!long_unpunctuated(&format!(
        "{} 3.5 {}",
        words(30),
        words(20)
    )));
    assert!(long_unpunctuated(&format!(
        "{} stop {}",
        words(40),
        words(40)
    )));
    assert!(!long_unpunctuated(&"don't ".repeat(31)));
}

#[test]
fn routing_function_words_skip_urls_paths_and_identifiers() {
    let score = |text: &str, language: &str| {
        distinct_function_word_scores_for_routing(text)
            .into_iter()
            .find(|(code, _)| *code == language)
            .map_or(0, |(_, score)| score)
    };

    for technical in [
        "https://example.com/do/to/i",
        "www.example.com/do/to/i",
        "foo_to_do_i",
        "/do/to/i",
        "do.to.i",
        "someone@example.com",
    ] {
        assert_eq!(score(technical, "pl"), 0, "{technical}");
    }
    assert_eq!(score("please use do to i in prose", "pl"), 0);
    assert!(score("nie jest dla nas bardzo proste", "pl") >= 3);
}

#[test]
fn mid_list_directions_and_paired_commas_are_never_dropped_as_hedges() {
    for (said, written) in [
        ("Go left, right, then straight.", "Go left, then straight."),
        ("Go left, right.", "Go left."),
        ("Is it left, right, or center?", "Is it left, or center?"),
        (
            "Choose a lane. Right, left, or center?",
            "Choose a lane. Left, or center?",
        ),
    ] {
        assert_eq!(
            super::check(said, written, Author::Hosted),
            Err(OutputGuardReason::ChangedContent),
            "{said}"
        );
    }
}
