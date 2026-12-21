pub(super) fn safe_numeric_version(value: &str) -> bool {
    value.len() <= 32
        && !value.is_empty()
        && value
            .split('.')
            .all(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
}
pub(super) fn safe_app_version(value: &str) -> bool {
    if value.len() > 48 {
        return false;
    }
    let (base, suffix) = value.split_once('-').unwrap_or((value, ""));
    base.split('.').count() == 3
        && safe_numeric_version(base)
        && (suffix.is_empty()
            || ["beta", "rc", "alpha", "dev"].iter().any(|channel| {
                suffix == *channel
                    || suffix
                        .strip_prefix(*channel)
                        .and_then(|rest| rest.strip_prefix('.'))
                        .is_some_and(safe_numeric_version)
            }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lifecycle_versions_reject_free_text() {
        for version in [
            "/Users/alice",
            "My App",
            "2.1.0-private words",
            "2.1.0-private",
            "https://private",
        ] {
            assert!(!safe_app_version(version));
            assert!(!safe_numeric_version(version));
        }
        assert!(safe_app_version("2.1.0-beta.4"));
    }
}
