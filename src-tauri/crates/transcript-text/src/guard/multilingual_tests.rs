use super::{check, check_clean_dictation, check_with_terms, Author, OutputGuardReason::*};

#[test]
fn business_values_survive_spacing_but_not_substitution_or_loss() {
    for (input, output) in [
        ("The invoice is $2,450.60", "The invoice is $2,450.06."),
        (
            "Die Forderung beträgt 1.234,56 €",
            "Die Forderung beträgt 1.234,65 €.",
        ),
        ("La remise est de 15 %", "La remise est de 15."),
        ("Le paiement est dû", "Le paiement de 500 € est dû."),
        (
            "El pago vence el 12.12.2026",
            "El pago vence el 12.11.2026.",
        ),
        ("La rata è di 300 €", "La rata è di 300 $."),
        ("O prazo é o 3º dia útil", "O prazo é o 4º dia útil."),
        ("De korting is 15%", "De korting is 51%."),
        (
            "Termin na zapłatę to 12.12.2026",
            "Termin na zapłatę to 12.12.2027.",
        ),
        (
            "Nach § 12 Abs. 3 UGB besteht kein Anspruch",
            "Nach Abs. 3 UGB besteht kein Anspruch.",
        ),
        (
            "Nach § 12 Abs. 3 UGB besteht kein Anspruch",
            "Nach § 12 Abs. 4 UGB besteht kein Anspruch.",
        ),
        ("Gemäß § 12 gilt die Frist", "Gemäß 12 gilt die Frist."),
        ("Nach § 12 gelten zwei Fristen", "Nach gelten zwei Fristen."),
        ("Pay £50 today", "Pay fifty today."),
        ("Pay ¥50 today", "Pay fifty today."),
        ("Pay ₹50 today", "Pay fifty today."),
        ("Pay ৳50 today", "Pay fifty today."),
        ("Pay ₨50 today", "Pay fifty today."),
        ("Pay the invoice", "Pay £50."),
        ("Pay the invoice", "Pay ¥50."),
        ("Pay the invoice", "Pay ₹50."),
        ("Pay the invoice", "Pay ৳50."),
        ("Pay the invoice", "Pay ₨50."),
    ] {
        for author in [Author::BuiltIn, Author::Hosted] {
            assert_eq!(check(input, output, author), Err(ChangedNumber), "{input}");
        }
        assert_eq!(
            check_clean_dictation(input, output),
            Err(ChangedNumber),
            "{input}"
        );
    }
}

#[test]
fn typography_and_abbreviations_are_not_value_changes() {
    for (input, output) in [
        (
            "Nach §12 Abs 3 UGB besteht kein Anspruch",
            "Nach § 12 Abs. 3 UGB besteht kein Anspruch.",
        ),
        (
            "Die Gebühr beträgt 1.234,56€",
            "Die Gebühr beträgt 1.234,56 €.",
        ),
        ("La TVA est de 15%", "La TVA est de 15\u{202f}%."),
        ("De korting is 15 %", "De korting is 15%."),
        ("The invoice is $ 1,200", "The invoice is $1,200."),
    ] {
        assert_eq!(check(input, output, Author::BuiltIn), Ok(()), "{input}");
        assert_eq!(check_clean_dictation(input, output), Ok(()), "{input}");
    }
}

#[test]
fn negation_loss_in_contracts_and_instructions() {
    for (input, word) in [
        ("The invoice is not due", "not"),
        ("The order ships without approval", "without"),
        ("The fee covers neither labor nor materials", "neither"),
        ("The fee covers neither labor nor materials", "nor"),
        ("Nach § 12 Abs. 3 UGB besteht kein Anspruch", "kein"),
        ("Die Zahlung ist nicht fällig", "nicht"),
        ("Für die Rechnung gibt es keine Freigabe", "keine"),
        ("Der Kunde hat keinen Anspruch", "keinen"),
        ("Die Regel gilt in keinem Fall", "keinem"),
        ("Die Frist bedarf keiner Verlängerung", "keiner"),
        ("Der Vertrag bedarf keines Nachtrags", "keines"),
        ("Die Ware wurde nie geliefert", "nie"),
        ("Die Ware wurde niemals geliefert", "niemals"),
        ("Für den Kunden ändert sich nichts", "nichts"),
        ("Der Vertrag gilt weder hier noch dort", "weder"),
        ("Der Vertrag gilt weder hier noch dort", "noch"),
        ("Die Zahlung erfolgt ohne Abzug", "ohne"),
        ("Le client ne peut accepter la clause", "ne"),
        (
            "Le client ne peut signer. La société refuse pas le contrat.",
            "ne",
        ),
        ("Le contrat n'est plus valable", "n'"),
        ("La facture n’est plus exigible", "n’"),
        ("Le client ne paie pas la facture", "pas"),
        ("Le client ne paie jamais la facture", "jamais"),
        ("Le client ne doit rien", "rien"),
        ("Le client ne doit aucun acompte", "aucun"),
        ("La société ne doit aucune indemnité", "aucune"),
        ("Le paiement est sans frais", "sans"),
        ("El cliente no acepta la oferta", "no"),
        ("El cliente nunca recibió la factura", "nunca"),
        ("El cliente jamás recibió la factura", "jamás"),
        ("El cliente no debe nada", "nada"),
        ("El cliente no debe ningún pago", "ningún"),
        ("El cliente no acepta ninguno", "ninguno"),
        ("El cliente no acepta ninguna oferta", "ninguna"),
        ("El pago se realiza sin comisión", "sin"),
        ("Il cliente non accetta la proposta", "non"),
        ("Il cliente non ha mai firmato", "mai"),
        ("Il cliente non deve nulla", "nulla"),
        ("Il cliente non deve niente", "niente"),
        ("Il cliente non deve nessun anticipo", "nessun"),
        ("Il cliente non ha delegato nessuno", "nessuno"),
        ("Il cliente non accetta nessuna proposta", "nessuna"),
        ("Il pagamento è senza interessi", "senza"),
        ("O cliente não aceita a oferta", "não"),
        ("O cliente nunca recebeu a fatura", "nunca"),
        ("O cliente jamais recebeu a fatura", "jamais"),
        ("O cliente não deve nada", "nada"),
        ("O cliente não fez nenhum pagamento", "nenhum"),
        ("O cliente não aceita nenhuma proposta", "nenhuma"),
        ("O pagamento é feito sem juros", "sem"),
        ("De betaling is niet ontvangen", "niet"),
        ("De klant heeft geen recht op vergoeding", "geen"),
        ("De klant heeft de factuur nooit ontvangen", "nooit"),
        ("De klant hoeft niets te betalen", "niets"),
        ("De betaling is zonder rente", "zonder"),
        ("Umowa nie jest ważna", "nie"),
        ("Klient nigdy nie otrzymał faktury", "nigdy"),
        ("Klient nic nie podpisał", "nic"),
        ("Żaden klient nie podpisał umowy", "Żaden"),
        ("Żadna umowa nie jest ważna", "Żadna"),
        ("Żadne roszczenie nie jest zasadne", "Żadne"),
        ("Płatność jest bez odsetek", "bez"),
    ] {
        let output = input.replacen(word, "", 1).replace("  ", " ");
        assert_eq!(
            check(input, &output, Author::BuiltIn),
            Err(ChangedNegation),
            "{input}: {word}"
        );
    }
}

#[test]
fn introduced_negations_also_change_meaning() {
    for (input, output) in [
        ("The invoice is due", "The invoice is not due."),
        ("Die Zahlung ist fällig", "Die Zahlung ist nicht fällig."),
        ("Le client peut signer", "Le client ne peut signer."),
        (
            "El cliente acepta la oferta",
            "El cliente no acepta la oferta.",
        ),
        (
            "Il cliente accetta la proposta",
            "Il cliente non accetta la proposta.",
        ),
        (
            "O cliente aceita a oferta",
            "O cliente não aceita a oferta.",
        ),
        ("De betaling is ontvangen", "De betaling is niet ontvangen."),
        ("Umowa jest ważna", "Umowa nie jest ważna."),
    ] {
        assert_eq!(
            check(input, output, Author::Hosted),
            Err(ChangedNegation),
            "{input}"
        );
    }
}

#[test]
fn colloquial_french_and_non_negative_homographs_remain_safe() {
    for (input, output) in [
        (
            "Le client paie pas la facture",
            "Le client ne paie pas la facture.",
        ),
        ("La facture est pas réglée", "La facture n’est pas réglée."),
        ("Le client n'a jamais payé", "Le client a jamais payé."),
        (
            "Die Rechnung ist noch offen",
            "Die Rechnung ist noch offen.",
        ),
        ("Il cliente ne ha diritto", "Il cliente ne ha diritto."),
        ("O valor está no contrato", "O valor está no contrato."),
    ] {
        assert_eq!(check(input, output, Author::BuiltIn), Ok(()), "{input}");
    }
}

#[test]
fn language_drift_requires_translation_intent() {
    let english = "The agreement is valid for the company and the client.";
    let german = "Der Vertrag gilt für die Firma und den Kunden.";
    for (input, output) in [
        (english, german),
        (german, english),
        (
            "Le contrat est valable pour la société et le client.",
            english,
        ),
        (
            "El contrato es válido para la empresa y el cliente.",
            english,
        ),
        (
            "Il contratto è valido per la società e il cliente.",
            english,
        ),
        ("O contrato é válido para a empresa e o cliente.", english),
        (
            "Het contract is geldig voor het bedrijf en de klant.",
            english,
        ),
        ("Umowa jest ważna dla firmy oraz dla klienta.", english),
    ] {
        assert_eq!(check(input, output, Author::Hosted), Err(ChangedLanguage));
        assert_eq!(
            check_with_terms(input, output, true, "", Author::Hosted),
            Ok(())
        );
    }
}

#[test]
fn mixed_language_terms_may_fix_a_mishearing_but_not_replace_an_existing_term() {
    let guard = |input, output| {
        check_with_terms(
            input,
            output,
            false,
            "Voicetypr, Deepgram, ACME AG, EU",
            Author::Hosted,
        )
    };
    assert_eq!(
        guard(
            "Die Rechnung für Voice Typer ist fällig",
            "Die Rechnung für Voicetypr ist fällig."
        ),
        Ok(())
    );
    assert_eq!(
        guard(
            "La facture de Voicetypr est prête",
            "La facture de Deepgram est prête."
        ),
        Err(ChangedContent)
    );
    assert_eq!(
        guard("Der Vertrag mit ACME AG gilt", "Der Vertrag mit ACME gilt."),
        Err(ChangedContent)
    );
    assert_eq!(
        guard("Umowa obowiązuje w EU", "Umowa obowiązuje w EU."),
        Ok(())
    );
    assert_eq!(
        guard("Umowa obowiązuje w EU", "Umowa obowiązuje."),
        Err(ChangedContent)
    );
}

#[test]
fn industry_terms_may_correct_mishearings_without_replacing_exact_terms() {
    let enabled = vec!["software-dev".to_string()];
    let known_terms =
        crate::packs::resolve_effective_vocabulary(Vec::<String>::new(), &enabled, Some("en"))
            .join(", ");
    let guard =
        |input, output| check_with_terms(input, output, false, &known_terms, Author::Hosted);
    assert_eq!(
        guard("check the cube cuttle config", "Check the kubectl config."),
        Ok(())
    );
    assert_eq!(
        guard(
            "use kubectl for deployment",
            "Use Kubernetes for deployment."
        ),
        Err(ChangedContent)
    );
}

#[test]
fn reasons_have_only_static_codes() {
    for reason in [
        MetaReply,
        Answered,
        ChangedNumber,
        ChangedNegation,
        ChangedLanguage,
        ChangedContent,
        ChangedSentences,
        LongUnpunctuated,
    ] {
        let code: &'static str = reason.code();
        assert_eq!(reason.to_string(), code);
        assert!(code.bytes().all(|c| c.is_ascii_lowercase() || c == b'_'));
    }
}
