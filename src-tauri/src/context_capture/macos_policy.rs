//! Static macOS bundle-ID policy for context capture (never reads documents or titles).
use super::Status;

pub(super) fn app_policy(bundle: &str) -> Result<(), Status> {
    match bundle {
        "com.apple.Terminal"
        | "com.googlecode.iterm2"
        | "dev.warp.Warp-Stable"
        | "com.mitchellh.ghostty"
        | "net.kovidgoyal.kitty"
        | "org.alacritty" => Err(Status::Unsupported),
        "com.agilebits.onepassword7"
        | "com.1password.1password"
        | "com.bitwarden.desktop"
        | "org.keepassxc.keepassxc"
        | "com.dashlane.Dashlane"
        | "com.lastpass.LastPass" => Err(Status::Secure),
        "com.apple.TextEdit"
        | "com.apple.iWork.Pages"
        | "com.apple.mail"
        | "com.apple.Safari"
        | "com.google.Chrome"
        | "com.google.Chrome.beta"
        | "org.mozilla.firefox"
        | "com.microsoft.edgemac"
        | "com.brave.Browser"
        | "com.microsoft.VSCode"
        | "com.microsoft.VSCodeInsiders"
        | "com.todesktop.230313mzl4w4u92"
        | "com.tinyspeck.slackmacgap"
        | "com.hnc.Discord"
        | "com.microsoft.teams2"
        | "com.microsoft.Word"
        | "com.microsoft.Outlook"
        | "com.apple.Notes"
        | "notion.id"
        | "md.obsidian"
        | "com.sublimetext.4"
        | "com.panic.Nova"
        | "dev.zed.Zed"
        | "com.apple.MobileSMS"
        | "net.whatsapp.WhatsApp"
        // AI assistants and agent apps: where prompts are dictated.
        | "com.openai.chat"
        | "com.openai.codex"
        | "com.anthropic.claudefordesktop"
        | "com.conductor.app"
        | "so.stencil.tern"
        | "at.studio.AsideBrowser" => Ok(()),
        _ => Err(Status::Denied),
    }
}

pub(super) fn hint_and_bundle_for_process(
    pid: i32,
) -> Option<(crate::writing::ContextHint, Option<String>)> {
    use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
    use objc2_foundation::NSString;
    if keytrigger::backend::secure_input_enabled() {
        return None;
    }
    objc2::rc::autoreleasepool(|_| {
        // SAFETY: public NSRunningApplication class method resolves the pinned
        // process even if it is no longer frontmost. Never fetch a window title.
        let app: Option<Retained<AnyObject>> = unsafe {
            msg_send![class!(NSRunningApplication), runningApplicationWithProcessIdentifier: pid]
        };
        let app = app?;
        let name: Option<Retained<NSString>> = unsafe { msg_send![&*app, localizedName] };
        let url: Option<Retained<AnyObject>> = unsafe { msg_send![&*app, bundleURL] };
        let path: Option<Retained<NSString>> =
            url.and_then(|url| unsafe { msg_send![&*url, path] });
        let bundle_id: Option<Retained<NSString>> = unsafe { msg_send![&*app, bundleIdentifier] };
        if keytrigger::backend::secure_input_enabled() {
            return None;
        }
        Some((
            crate::writing::ContextHint {
                app_name: name.map(|s| s.to_string()),
                process_path: path.map(|s| s.to_string()),
                ..Default::default()
            },
            bundle_id.map(|s| s.to_string()),
        ))
    })
}
