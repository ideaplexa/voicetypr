//! Which providers keep Polish text on this computer, for the window.
use super::PROVIDER_CUSTOM;

/// The same loopback rule the executor applies under a cloud Polish block.
/// OpenAI without its own key uses the custom endpoint.
pub(super) fn on_device_providers(custom_url: Option<&str>, openai_has_key: bool) -> Vec<String> {
    if !custom_url.is_some_and(crate::ai::executor::is_loopback) {
        return Vec::new();
    }
    let mut providers = vec![PROVIDER_CUSTOM.to_string()];
    if !openai_has_key {
        providers.push("openai".to_string());
    }
    providers
}

#[cfg(test)]
mod tests {
    use super::on_device_providers;

    #[test]
    fn only_a_loopback_custom_endpoint_counts_as_on_this_computer() {
        assert!(on_device_providers(None, false).is_empty());
        assert!(on_device_providers(Some("https://llm.example.com/v1"), false).is_empty());
        assert!(on_device_providers(Some("http://192.168.1.20:1234/v1"), false).is_empty());
        assert_eq!(
            on_device_providers(Some("http://127.0.0.1:11434/v1"), true),
            ["custom"]
        );
        assert_eq!(
            on_device_providers(Some("http://localhost:1234/v1"), false),
            ["custom", "openai"]
        );
    }
}
