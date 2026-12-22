//! Live website revalidation for website-scoped delivery effects.

/// Pure gate used by tests and delivery seams: an unreadable host never matches.
pub(crate) fn host_satisfies(required_domain: &str, current_host: Option<&str>) -> bool {
    current_host.is_some_and(|host| {
        crate::writing::browser_site::host_matches_domain(host, required_domain)
    })
}

/// Read the frontmost browser's active tab now. Native capture is synchronous,
/// so callers on an async runtime use [`live_matches`].
pub(crate) fn live_matches_blocking(required_domain: &str) -> bool {
    host_satisfies(
        required_domain,
        crate::context_capture::frontmost_host().as_deref(),
    )
}

/// Bounded asynchronous form for delivery planning before the blocking paste worker.
pub(crate) async fn live_matches(required_domain: &str) -> bool {
    let domain = required_domain.to_owned();
    tokio::task::spawn_blocking(move || live_matches_blocking(&domain))
        .await
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::host_satisfies;

    #[test]
    fn website_gates_fail_closed_on_another_site_or_an_unreadable_host() {
        assert!(host_satisfies("chatgpt.com", Some("chatgpt.com")));
        assert!(host_satisfies("chatgpt.com", Some("foo.chatgpt.com")));
        assert!(!host_satisfies("chatgpt.com", Some("mail.google.com")));
        assert!(!host_satisfies("chatgpt.com", None));
    }
}
