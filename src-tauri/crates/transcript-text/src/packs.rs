use std::collections::HashSet;

pub const HIGH_COVERAGE_LANGUAGE_BUDGET: usize = 500;
pub const LOW_COVERAGE_LANGUAGE_BUDGET: usize = 100;
pub const DEFAULT_LANGUAGE_BUDGET: usize = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DictionaryPack {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub languages: &'static [&'static str],
    pub terms: &'static [&'static str],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DictionaryPackMetadata {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub languages: &'static [&'static str],
    pub term_count: usize,
}

const LEGAL_DE_TERMS: &[&str] = &[
    "ABGB",
    "BGB",
    "HGB",
    "StGB",
    "StPO",
    "ZPO",
    "EO",
    "IO",
    "UGB",
    "GmbHG",
    "AktG",
    "InsO",
    "MRG",
    "WEG",
    "DSGVO",
    "KSchG",
    "AGB",
    "JN",
    "GBG",
    "BAO",
    "UStG",
    "EStG",
    "KStG",
    "OGH",
    "BGH",
    "VfGH",
    "VwGH",
    "EuGH",
    "LVwG",
    "BFG",
    "Oberlandesgericht",
    "Landesgericht",
    "Bezirksgericht",
    "Amtsgericht",
    "Grundbuchsgericht",
    "Firmenbuchgericht",
    "Verfassungsgerichtshof",
    "Verwaltungsgerichtshof",
    "Oberster Gerichtshof",
    "Bundesverwaltungsgericht",
    "Staatsanwaltschaft",
    "Generalprokuratur",
    "Höchstbetragshypothek",
    "Grundbuch",
    "Grundbuchsauszug",
    "Klagebegehren",
    "Streitwert",
    "Rechtsanwalt",
    "Rechtsanwältin",
    "Vollmacht",
    "Schriftsatz",
    "Berufung",
    "Revision",
    "Rekurs",
    "einstweilige Verfügung",
    "Schadenersatz",
    "Gewährleistung",
    "Verjährung",
    "Insolvenzverfahren",
    "Konkurs",
    "Sanierungsverfahren",
    "Treuhänder",
    "Notariatsakt",
    "Firmenbuch",
    "Dienstbarkeit",
    "Erbvertrag",
    "Pflichtteil",
    "Mietrechtsgesetz",
    "Haftungsausschluss",
    "Gerichtsstand",
    "Zustellvollmacht",
    "Beglaubigung",
    "Prokura",
    "Handelsregister",
    "Zivilrecht",
    "Strafrecht",
    "Verwaltungsrecht",
    "Gesellschaftsrecht",
    "Arbeitsrecht",
    "Mietrecht",
    "Erbrecht",
    "Familienrecht",
    "Vertragsrecht",
    "Sachenrecht",
    "Unterhaltsrecht",
    "Anfechtung",
    "Nichtigkeit",
    "Vertragsstrafe",
    "Konventionalstrafe",
    "Erfüllungsanspruch",
    "Bereicherungsanspruch",
    "Feststellungsklage",
    "Leistungsklage",
    "Gestaltungsklage",
    "Widerklage",
    "Klageerwiderung",
    "Tagsatzung",
    "Beweisverfahren",
    "Gutachten",
    "Sachverständiger",
    "Zeugenvernehmung",
    "Exekution",
    "Exekutionsantrag",
    "Zwangsvollstreckung",
    "Fahrnisexekution",
    "Gehaltsexekution",
    "Pfändung",
    "Drittschuldner",
    "Exekutionstitel",
    "Ratenbewilligung",
    "Gesellschaftsvertrag",
    "Geschäftsführer",
    "Aufsichtsrat",
    "Generalversammlung",
    "Hauptversammlung",
    "Stammeinlage",
    "Grundkapital",
    "Stammkapital",
    "Gesellschafterbeschluss",
    "Firmenbuchauszug",
    "Vertretungsmacht",
    "Einzelprokura",
    "Gesamtprokura",
    "Gewerbeberechtigung",
    "Gewerbeanmeldung",
    "Unternehmensgegenstand",
    "Satzung",
    "Gründungsakt",
    "Zweigniederlassung",
    "Verschmelzung",
    "Umwandlung",
    "Liquidation",
    "Rechtsmittel",
    "außerordentliche Revision",
    "Rechtskraft",
    "Amtshaftung",
    "Geschworenengericht",
    "Vorverfahren",
    "Notar",
    "Apostille",
    "Treuhandauftrag",
    "Pflichtteilsrecht",
    "Erbfolge",
    "Testamentsvollstrecker",
    "Grundstückskaufvertrag",
    "Eigentumsrecht",
    "Baurecht",
    "Wohnungseigentum",
];

const LEGAL_EN_TERMS: &[&str] = &[
    "indemnification",
    "subpoena",
    "affidavit",
    "tortfeasor",
    "estoppel",
    "force majeure",
    "fiduciary",
    "arbitration",
    "deposition",
    "voir dire",
    "amicus curiae",
    "res judicata",
    "pro bono",
    "escrow",
    "encumbrance",
    "covenant",
    "injunction",
    "stipulated",
    "appellant",
    "appellee",
    "plaintiff",
    "defendant",
    "jurisdiction",
    "statute of limitations",
    "NDA",
    "MSA",
    "SLA",
    "GDPR",
    "CCPA",
    "HIPAA",
    "litigation",
    "mediation",
    "settlement agreement",
    "discovery",
    "interrogatories",
    "request for production",
    "motion to dismiss",
    "summary judgment",
    "preliminary injunction",
    "temporary restraining order",
    "declaratory judgment",
    "bench trial",
    "jury trial",
    "cross-examination",
    "direct examination",
    "hearsay",
    "admissibility",
    "chain of custody",
    "burden of proof",
    "reasonable doubt",
    "probable cause",
    "due process",
    "equal protection",
    "habeas corpus",
    "mens rea",
    "actus reus",
    "strict liability",
    "negligence",
    "gross negligence",
    "contributory negligence",
    "comparative fault",
    "proximate cause",
    "compensatory damages",
    "punitive damages",
    "liquidated damages",
    "specific performance",
    "breach of contract",
    "material breach",
    "anticipatory repudiation",
    "consideration",
    "counteroffer",
    "unilateral contract",
    "bilateral contract",
    "promissory estoppel",
    "unconscionability",
    "severability",
    "merger clause",
    "choice of law",
    "governing law",
    "venue",
    "forum selection",
    "arbitration agreement",
    "class action",
    "mass tort",
    "product liability",
    "malpractice",
    "wrongful termination",
    "non-compete",
    "non-solicitation",
    "confidentiality agreement",
    "trade secret",
    "intellectual property",
    "copyright infringement",
    "trademark infringement",
    "patent infringement",
    "licensing agreement",
    "sublicense",
    "royalty",
    "indemnity",
    "hold harmless",
    "limitation of liability",
    "consequential damages",
    "articles of incorporation",
    "bylaws",
    "board resolution",
    "shareholder agreement",
    "proxy statement",
    "derivative action",
    "fiduciary duty",
    "duty of care",
    "duty of loyalty",
    "business judgment rule",
    "piercing the corporate veil",
    "asset purchase agreement",
    "stock purchase agreement",
    "due diligence",
    "closing conditions",
    "representations and warranties",
    "escrow agreement",
    "earnout",
    "Chapter 7",
    "Chapter 11",
    "debtor in possession",
    "automatic stay",
    "secured creditor",
    "unsecured claim",
    "preferential transfer",
    "power of attorney",
    "notary public",
    "expert witness",
    "evidentiary hearing",
    "appellate brief",
    "certiorari",
    "writ of mandamus",
    "en banc",
    "remand",
    "vacatur",
    "stare decisis",
    "obiter dictum",
];

const MEDICAL_EN_DE_TERMS: &[&str] = &[
    "dyspnea",
    "tachycardia",
    "bradycardia",
    "hypotension",
    "hypertension",
    "hypoglycemia",
    "hyperglycemia",
    "hypoxemia",
    "cyanosis",
    "edema",
    "syncope",
    "vertigo",
    "hematemesis",
    "hematochezia",
    "melena",
    "hemoptysis",
    "hematuria",
    "dysuria",
    "paresthesia",
    "paresis",
    "aphasia",
    "dysphagia",
    "photophobia",
    "nystagmus",
    "tinnitus",
    "pruritus",
    "urticaria",
    "erythema",
    "jaundice",
    "delirium",
    "myocardium",
    "pericardium",
    "endocardium",
    "pleura",
    "peritoneum",
    "mediastinum",
    "diaphragm",
    "esophagus",
    "larynx",
    "pharynx",
    "trachea",
    "bronchioles",
    "alveoli",
    "pulmonary artery",
    "vena cava",
    "carotid artery",
    "cerebellum",
    "brainstem",
    "spinal cord",
    "meninges",
    "electrocardiogram",
    "echocardiography",
    "computed tomography",
    "magnetic resonance imaging",
    "endoscopy",
    "colonoscopy",
    "gastroscopy",
    "bronchoscopy",
    "laparoscopy",
    "biopsy",
    "histopathology",
    "urinalysis",
    "lumbar puncture",
    "arterial blood gas",
    "troponin",
    "D-dimer",
    "myocardial infarction",
    "atrial fibrillation",
    "pulmonary embolism",
    "chronic obstructive pulmonary disease",
    "Anamnese",
    "körperliche Untersuchung",
    "Auskultation",
    "Palpation",
    "Perkussion",
    "Blutdruck",
    "Herzfrequenz",
    "Atemfrequenz",
    "Sauerstoffsättigung",
    "Körpertemperatur",
    "Elektrokardiogramm",
    "Echokardiographie",
    "Computertomographie",
    "Magnetresonanztomographie",
    "Endoskopie",
    "Koloskopie",
    "Gastroskopie",
    "Bronchoskopie",
    "Laparoskopie",
    "Biopsie",
    "Histopathologie",
    "Blutkultur",
    "Urinuntersuchung",
    "Lumbalpunktion",
    "Spirometrie",
    "Pulsoxymetrie",
    "arterielle Blutgasanalyse",
    "Kreatinin",
    "C-reaktives Protein",
    "Blutsenkungsgeschwindigkeit",
    "HbA1c",
    "glomeruläre Filtrationsrate",
    "Herzinfarkt",
    "Herzinsuffizienz",
    "Vorhofflimmern",
    "Lungenembolie",
    "Pneumothorax",
    "Lungenentzündung",
    "chronisch obstruktive Lungenerkrankung",
    "Asthma bronchiale",
    "Diabetes mellitus",
    "diabetische Ketoazidose",
    "Hypothyreose",
    "Hyperthyreose",
    "chronische Nierenerkrankung",
    "akutes Nierenversagen",
    "Leberzirrhose",
    "Pankreatitis",
    "Cholezystitis",
    "Appendizitis",
    "Divertikulitis",
    "Morbus Crohn",
    "Colitis ulcerosa",
    "Meningitis",
    "Epilepsie",
    "Multiple Sklerose",
    "Morbus Parkinson",
    "Alzheimer-Demenz",
    "Schlaganfall",
    "transitorische ischämische Attacke",
    "Subarachnoidalblutung",
    "Anämie",
    "Leukämie",
    "Lymphom",
    "Sepsis",
    "septischer Schock",
    "Anaphylaxie",
    "rheumatoide Arthritis",
    "Osteoporose",
    "Osteoarthritis",
];

const SOFTWARE_DEV_TERMS: &[&str] = &[
    "Kubernetes",
    "kubectl",
    "TypeScript",
    "JavaScript",
    "PostgreSQL",
    "GraphQL",
    "WebAssembly",
    "WebSocket",
    "OAuth",
    "OAuth2",
    "JWT",
    "gRPC",
    "Docker",
    "Terraform",
    "GitHub",
    "GitLab",
    "Tauri",
    "Cargo",
    "Rustfmt",
    "Clippy",
    "PyTorch",
    "ONNX",
    "CUDA",
    "Vulkan",
    "Metal",
    "Core ML",
    "ffmpeg",
    "nginx",
    "Redis",
    "Kafka",
    "Prometheus",
    "Grafana",
    "OpenTelemetry",
    "CI/CD",
    "Rust",
    "Python",
    "Node.js",
    "React",
    "Next.js",
    "Vite",
    "Vitest",
    "pnpm",
    "npm",
    "Swift",
    "SwiftUI",
    "Kotlin",
    "Dart",
    "Flutter",
    ".NET",
    "C#",
    "C++",
    "CMake",
    "LLVM",
    "Linux",
    "macOS",
    "Docker Compose",
    "containerd",
    "Helm",
    "Istio",
    "Envoy",
    "Ansible",
    "Pulumi",
    "CloudFormation",
    "AWS",
    "Azure",
    "S3",
    "EC2",
    "Lambda",
    "ECS",
    "EKS",
    "CloudFront",
    "CloudWatch",
    "DynamoDB",
    "RDS",
    "Aurora",
    "etcd",
    "kubelet",
    "Kubernetes Ingress",
    "service mesh",
    "observability",
    "distributed tracing",
    "service-level objective",
    "error budget",
    "blue-green deployment",
    "canary deployment",
    "rolling deployment",
    "feature flag",
    "infrastructure as code",
    "GitOps",
    "DevSecOps",
    "container registry",
    "continuous integration",
    "continuous delivery",
    "continuous deployment",
    "microservices",
    "monorepo",
    "API gateway",
    "REST",
    "JSON",
    "YAML",
    "TOML",
    "protobuf",
    "OpenAPI",
    "WebRTC",
    "QUIC",
    "HTTP/2",
    "HTTP/3",
    "TLS",
    "mTLS",
    "SSH",
    "DNS",
    "TCP/IP",
    "UDP",
    "Server-Sent Events",
    "OpenID Connect",
    "SAML",
    "SSO",
    "MFA",
    "PKCE",
    "OIDC",
];

const FINANCE_TERMS: &[&str] = &[
    "EBITDA",
    "EBIT",
    "DCF",
    "CAGR",
    "GAAP",
    "IFRS",
    "HGB",
    "UGB",
    "SEC",
    "BaFin",
    "FMA",
    "amortization",
    "depreciation",
    "receivables",
    "cap table",
    "term sheet",
    "fiduciary",
    "hedging",
    "liquidity",
    "solvency",
    "ROI",
    "ROE",
    "ROA",
    "WACC",
    "NPV",
    "IRR",
    "enterprise value",
    "equity value",
    "market capitalization",
    "free cash flow",
    "operating cash flow",
    "net income",
    "gross margin",
    "operating margin",
    "profit margin",
    "revenue recognition",
    "cost of goods sold",
    "COGS",
    "SG&A",
    "R&D",
    "capex",
    "opex",
    "working capital",
    "net working capital",
    "accounts receivable",
    "accounts payable",
    "accrued expenses",
    "deferred revenue",
    "goodwill",
    "intangible assets",
    "fixed assets",
    "balance sheet",
    "income statement",
    "cash flow statement",
    "trial balance",
    "general ledger",
    "journal entry",
    "double-entry bookkeeping",
    "accrual accounting",
    "cash accounting",
    "impairment",
    "write-down",
    "straight-line depreciation",
    "provisions",
    "contingent liability",
    "equity financing",
    "debt financing",
    "convertible note",
    "preferred stock",
    "stock option",
    "vesting",
    "liquidation preference",
    "pre-money valuation",
    "post-money valuation",
    "valuation multiple",
    "purchase price allocation",
    "quality of earnings",
    "audit opinion",
    "materiality",
    "consolidation",
    "minority interest",
    "yield curve",
    "credit spread",
    "covenant",
    "collateral",
    "leverage ratio",
    "debt service coverage ratio",
    "debt-to-equity",
    "capital structure",
    "bilanzieren",
    "Bilanz",
    "Gewinn- und Verlustrechnung",
    "GuV",
    "Kapitalflussrechnung",
    "Jahresabschluss",
    "Konzernabschluss",
    "Lagebericht",
    "Bilanzierung",
    "Hauptbuch",
    "Kontenrahmen",
    "Kontenplan",
    "Buchungsbeleg",
    "Buchungssatz",
    "Abschreibung",
    "AfA",
    "Anlagevermögen",
    "Umlaufvermögen",
    "Eigenkapital",
    "Fremdkapital",
    "Rückstellungen",
    "Verbindlichkeiten",
    "Forderungen",
    "Rechnungsabgrenzungsposten",
    "Umsatzsteuer",
    "Vorsteuer",
    "Steuerberater",
    "Steuerprüfung",
    "Betriebsprüfung",
    "Körperschaftsteuer",
    "Gewerbesteuer",
    "Einkommensteuer",
    "Kapitalertragsteuer",
    "Solidaritätszuschlag",
    "Kleinunternehmerregelung",
    "Reverse-Charge-Verfahren",
    "innergemeinschaftliche Lieferung",
    "innergemeinschaftlicher Erwerb",
    "Dauerfristverlängerung",
    "Umsatzsteuervoranmeldung",
    "Umsatzsteuererklärung",
];

pub const DICTIONARY_PACKS: &[DictionaryPack] = &[
    DictionaryPack {
        id: "legal-de",
        name: "Legal — German & Austrian",
        description: "Statutes, courts, procedure, contracts, insolvency, tenancy, and company law.",
        languages: &["de"],
        terms: LEGAL_DE_TERMS,
    },
    DictionaryPack {
        id: "legal-en",
        name: "Legal — English",
        description: "Common-law litigation, contracts, corporate, intellectual-property, and insolvency terms.",
        languages: &["en"],
        terms: LEGAL_EN_TERMS,
    },
    DictionaryPack {
        id: "medical-en-de",
        name: "Medical — English & German",
        description: "Clinical symptoms, anatomy, diagnostics, laboratory values, and frequent diagnoses.",
        languages: &["en", "de"],
        terms: MEDICAL_EN_DE_TERMS,
    },
    DictionaryPack {
        id: "software-dev",
        name: "Software & DevOps",
        description: "Programming languages, frameworks, cloud services, infrastructure, security, and delivery terms.",
        languages: &["universal"],
        terms: SOFTWARE_DEV_TERMS,
    },
    DictionaryPack {
        id: "finance",
        name: "Finance & Accounting",
        description: "Financial metrics, valuation, reporting, audit, tax, and German accounting terms.",
        languages: &["en", "de"],
        terms: FINANCE_TERMS,
    },
];

pub fn dictionary_packs() -> &'static [DictionaryPack] {
    DICTIONARY_PACKS
}

pub fn dictionary_pack_metadata() -> Vec<DictionaryPackMetadata> {
    DICTIONARY_PACKS
        .iter()
        .map(|pack| DictionaryPackMetadata {
            id: pack.id,
            name: pack.name,
            description: pack.description,
            languages: pack.languages,
            term_count: pack.terms.len(),
        })
        .collect()
}

pub fn dictionary_pack(id: &str) -> Option<&'static DictionaryPack> {
    let normalized = id.trim().to_ascii_lowercase();
    DICTIONARY_PACKS.iter().find(|pack| pack.id == normalized)
}

pub fn sanitize_dictionary_pack_ids(ids: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut sanitized = Vec::new();
    for id in ids {
        let normalized = id.trim().to_ascii_lowercase();
        if normalized.is_empty() || !seen.insert(normalized.clone()) {
            continue;
        }
        if let Some(pack) = dictionary_pack(&normalized) {
            sanitized.push(pack.id.to_string());
        }
    }
    sanitized
}

fn language_base(language: Option<&str>) -> Option<String> {
    language?
        .trim()
        .split(['-', '_'])
        .next()
        .filter(|base| !base.is_empty())
        .map(str::to_ascii_lowercase)
}

pub fn vocabulary_budget(language: Option<&str>) -> usize {
    match language_base(language).as_deref() {
        Some("en" | "de" | "fr" | "pt" | "nl" | "pl") => HIGH_COVERAGE_LANGUAGE_BUDGET,
        Some("es" | "it") => LOW_COVERAGE_LANGUAGE_BUDGET,
        _ => DEFAULT_LANGUAGE_BUDGET,
    }
}

fn pack_matches_language(pack: &DictionaryPack, language: Option<&str>) -> bool {
    if pack.languages.contains(&"universal") {
        return true;
    }
    let Some(base) = language_base(language) else {
        return true;
    };
    pack.languages
        .iter()
        .any(|pack_language| *pack_language == base)
}

fn push_term(output: &mut Vec<String>, seen: &mut HashSet<String>, value: &str, limit: usize) {
    if output.len() >= limit {
        return;
    }
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return;
    }
    if seen.insert(trimmed.to_lowercase()) {
        output.push(trimmed.to_string());
    }
}

/// Lowercase spellings in the packs whose exact case is part of the tool or
/// project name. Ordinary lowercase nouns are not listed: sentence-initial
/// capitalization of "discovery" or "indemnification" is correct cleanup, not
/// damage to the pack spelling.
const EXACT_LOWERCASE_PACK_TERMS: &[&str] = &[
    "kubectl",
    "ffmpeg",
    "nginx",
    "pnpm",
    "npm",
    "containerd",
    "etcd",
    "kubelet",
];

fn pack_term_preserves_exact_case(term: &str) -> bool {
    term.split_whitespace().all(|part| {
        part.chars().any(char::is_uppercase) || EXACT_LOWERCASE_PACK_TERMS.contains(&part)
    })
}

pub fn resolve_effective_vocabulary<I, S>(
    personal_terms: I,
    enabled_pack_ids: &[String],
    language: Option<&str>,
) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    resolve_effective_vocabulary_with_limit(
        personal_terms,
        enabled_pack_ids,
        language,
        vocabulary_budget(language),
    )
}

pub fn resolve_effective_vocabulary_with_limit<I, S>(
    personal_terms: I,
    enabled_pack_ids: &[String],
    language: Option<&str>,
    limit: usize,
) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    resolve_vocabulary_with_pack_filter(personal_terms, enabled_pack_ids, language, limit, |_| true)
}

/// Effective vocabulary for exact-casing protection. Personal entries always
/// keep their chosen spelling. Pack entries join this smaller list only when
/// their casing is part of a proper name, acronym or explicitly lowercase tool
/// spelling; ordinary lowercase nouns still receive normal sentence-initial
/// capitalization. Ordering and language/budget semantics match
/// [`resolve_effective_vocabulary_with_limit`].
pub fn resolve_case_protected_vocabulary<I, S>(
    personal_terms: I,
    enabled_pack_ids: &[String],
    language: Option<&str>,
) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    resolve_vocabulary_with_pack_filter(
        personal_terms,
        enabled_pack_ids,
        language,
        vocabulary_budget(language),
        pack_term_preserves_exact_case,
    )
}

fn resolve_vocabulary_with_pack_filter<I, S>(
    personal_terms: I,
    enabled_pack_ids: &[String],
    language: Option<&str>,
    limit: usize,
    include_pack_term: impl Fn(&str) -> bool,
) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut output = Vec::new();
    let mut seen = HashSet::new();
    for term in personal_terms {
        if output.len() >= limit {
            break;
        }
        push_term(&mut output, &mut seen, term.as_ref(), limit);
    }

    if output.len() < limit {
        for id in sanitize_dictionary_pack_ids(enabled_pack_ids) {
            let Some(pack) = dictionary_pack(&id) else {
                continue;
            };
            if !pack_matches_language(pack, language) {
                continue;
            }
            for term in pack.terms {
                if output.len() >= limit {
                    break;
                }
                if include_pack_term(term) {
                    push_term(&mut output, &mut seen, term, limit);
                }
            }
            if output.len() >= limit {
                break;
            }
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn catalog_has_the_five_curated_packs_in_order() {
        let metadata = dictionary_pack_metadata();
        assert_eq!(
            metadata.iter().map(|pack| pack.id).collect::<Vec<_>>(),
            vec![
                "legal-de",
                "legal-en",
                "medical-en-de",
                "software-dev",
                "finance"
            ]
        );
        assert!(metadata.iter().all(|pack| !pack.name.is_empty()
            && !pack.description.is_empty()
            && !pack.languages.is_empty()
            && pack.term_count > 0));
    }

    #[test]
    fn pack_sizes_stay_inside_their_curated_bounds() {
        let counts: std::collections::HashMap<_, _> = dictionary_pack_metadata()
            .into_iter()
            .map(|pack| (pack.id, pack.term_count))
            .collect();
        assert!((120..=160).contains(&counts["legal-de"]));
        assert!((100..=140).contains(&counts["legal-en"]));
        assert!((120..=150).contains(&counts["medical-en-de"]));
        assert!((80..=120).contains(&counts["software-dev"]));
        assert!((100..=130).contains(&counts["finance"]));
    }

    #[test]
    fn catalog_terms_have_no_blank_or_case_insensitive_duplicates() {
        for pack in dictionary_packs() {
            let mut seen = HashSet::new();
            for term in pack.terms {
                assert!(!term.trim().is_empty(), "{} has a blank term", pack.id);
                assert!(
                    seen.insert(term.to_lowercase()),
                    "{} duplicates {term}",
                    pack.id
                );
            }
        }
    }

    #[test]
    fn language_budgets_match_the_proven_biasing_bounds() {
        for language in ["en", "de-AT", "fr", "pt", "nl", "pl"] {
            assert_eq!(vocabulary_budget(Some(language)), 500, "{language}");
        }
        for language in ["es", "it"] {
            assert_eq!(vocabulary_budget(Some(language)), 100, "{language}");
        }
        assert_eq!(vocabulary_budget(Some("ja")), 300);
        assert_eq!(vocabulary_budget(None), 300);
    }

    #[test]
    fn sanitizing_ids_drops_unknown_blank_and_duplicate_entries() {
        assert_eq!(
            sanitize_dictionary_pack_ids(&ids(&[
                " legal-de ",
                "LEGAL-DE",
                "unknown-pack",
                "",
                "finance",
            ])),
            vec!["legal-de".to_string(), "finance".to_string()]
        );
    }

    #[test]
    fn personal_terms_come_first_and_shadow_pack_spellings() {
        let resolved = resolve_effective_vocabulary(
            ["grundbuch", "Voicetypr"],
            &ids(&["legal-de"]),
            Some("de"),
        );
        assert_eq!(resolved[0], "grundbuch");
        assert_eq!(resolved[1], "Voicetypr");
        assert_eq!(
            resolved
                .iter()
                .filter(|term| term.to_lowercase() == "grundbuch")
                .count(),
            1
        );
    }

    #[test]
    fn case_protected_vocabulary_keeps_only_case_significant_pack_spellings() {
        let resolved = resolve_case_protected_vocabulary(
            ["lowercase personal"],
            &ids(&["legal-en", "software-dev"]),
            Some("en"),
        );
        assert_eq!(resolved[0], "lowercase personal");
        for expected in ["kubectl", "Kubernetes", "macOS", "Core ML", "CI/CD"] {
            assert!(resolved.contains(&expected.to_string()), "{expected}");
        }
        for ordinary in [
            "indemnification",
            "force majeure",
            "service mesh",
            "observability",
        ] {
            assert!(!resolved.contains(&ordinary.to_string()), "{ordinary}");
        }

        let german = resolve_case_protected_vocabulary(
            Vec::<String>::new(),
            &ids(&["legal-de"]),
            Some("de"),
        );
        assert!(german.contains(&"ABGB".to_string()));
        assert!(!german.contains(&"einstweilige Verfügung".to_string()));
    }

    #[test]
    fn pack_terms_fill_the_budget_after_personal_terms() {
        let personal = (0..490)
            .map(|index| format!("personal-{index}"))
            .collect::<Vec<_>>();
        let resolved = resolve_effective_vocabulary(
            &personal,
            &ids(&["legal-de", "medical-en-de", "software-dev"]),
            Some("de"),
        );
        assert_eq!(resolved.len(), 500);
        assert_eq!(resolved[..490], personal[..]);
        assert_eq!(resolved[490], "ABGB");
    }

    #[test]
    fn language_specific_packs_follow_the_active_base_language() {
        let german = resolve_effective_vocabulary(
            Vec::<String>::new(),
            &ids(&["legal-de", "legal-en"]),
            Some("de-AT"),
        );
        assert!(german.contains(&"ABGB".to_string()));
        assert!(!german.contains(&"subpoena".to_string()));

        let german_underscore = resolve_effective_vocabulary(
            Vec::<String>::new(),
            &ids(&["legal-de", "legal-en"]),
            Some("de_AT"),
        );
        assert!(german_underscore.contains(&"ABGB".to_string()));

        let english = resolve_effective_vocabulary(
            Vec::<String>::new(),
            &ids(&["legal-de", "legal-en"]),
            Some("en-GB"),
        );
        assert!(!english.contains(&"ABGB".to_string()));
        assert!(english.contains(&"subpoena".to_string()));
    }

    #[test]
    fn universal_packs_apply_to_every_language_but_language_packs_do_not() {
        let resolved = resolve_effective_vocabulary(
            Vec::<String>::new(),
            &ids(&["legal-de", "software-dev"]),
            Some("ja"),
        );
        assert!(resolved.contains(&"Kubernetes".to_string()));
        assert!(!resolved.contains(&"ABGB".to_string()));
    }

    #[test]
    fn unknown_language_absence_does_not_filter_enabled_packs() {
        let resolved = resolve_effective_vocabulary(
            Vec::<String>::new(),
            &ids(&["legal-de", "legal-en"]),
            None,
        );
        assert!(resolved.contains(&"ABGB".to_string()));
        assert!(resolved.contains(&"subpoena".to_string()));
    }

    #[test]
    fn all_enabled_packs_stay_inside_each_language_budget() {
        let all = ids(&[
            "legal-de",
            "legal-en",
            "medical-en-de",
            "software-dev",
            "finance",
        ]);
        for language in ["en", "de"] {
            let resolved = resolve_effective_vocabulary(Vec::<String>::new(), &all, Some(language));
            assert!(
                resolved.len() <= 500,
                "{language} resolved {}",
                resolved.len()
            );
        }
        for language in ["es", "it"] {
            let resolved = resolve_effective_vocabulary(Vec::<String>::new(), &all, Some(language));
            assert!(
                resolved.len() <= 100,
                "{language} resolved {}",
                resolved.len()
            );
        }
    }

    #[test]
    fn explicit_provider_limit_is_never_exceeded() {
        let resolved = resolve_effective_vocabulary_with_limit(
            ["PersonalTerm"],
            &ids(&["legal-de"]),
            Some("de"),
            8,
        );
        assert_eq!(resolved.len(), 8);
        assert_eq!(resolved[0], "PersonalTerm");
    }

    #[test]
    fn cross_pack_duplicates_are_resolved_once_in_enabled_pack_order() {
        let resolved = resolve_effective_vocabulary(
            Vec::<String>::new(),
            &ids(&["legal-de", "finance"]),
            Some("de"),
        );
        assert_eq!(
            resolved
                .iter()
                .filter(|term| term.as_str() == "UGB")
                .count(),
            1
        );
    }
}
