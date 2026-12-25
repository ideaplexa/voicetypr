//! Resolve installed CLIs to absolute paths. Only explicit refresh hydrates
//! the login-shell PATH; ordinary lookups use the cached or fast path.

#[cfg(unix)]
use super::process::{apply_no_window, run_isolated_command, MAX_CAPTURE_BYTES};
#[cfg(unix)]
use std::ffi::OsStr;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
#[cfg(unix)]
use std::time::Duration;
#[cfg(unix)]
use tokio::process::Command;
use tokio::sync::Mutex;

/// Login shells commonly initialize language managers and may take several
/// seconds during app startup. This runs once and remains strictly bounded.
#[cfg(unix)]
const LOGIN_SHELL_PATH_TIMEOUT: Duration = Duration::from_secs(15);

/// Cached resolved PATH, carried as an `OsString` so raw OS paths survive
/// without UTF-8 conversion. Finder-launched macOS apps inherit a minimal PATH;
/// normal calls reuse the hydrated login-shell PATH, while explicit Refresh
/// replaces it so newly installed CLIs appear without an app restart.
pub(super) static RESOLVED_PATH: OnceLock<Mutex<Option<OsString>>> = OnceLock::new();

/// Resolution outcome used by probe state mapping. Public callers retain the
/// historical `Option<PathBuf>` wrapper, while detection can distinguish a
/// missing binary from a deliberately rejected launcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum BinaryResolution {
    Found(PathBuf),
    Missing,
    UnsafeLauncher,
}

/// Resolve all PATH candidates and continue after unsafe launchers. A rejected
/// first match must never hide a later native executable.
fn select_safe_candidate(candidates: impl IntoIterator<Item = PathBuf>) -> BinaryResolution {
    let mut saw_unsafe = false;
    for candidate in candidates {
        if is_allowed_binary(&candidate) {
            return BinaryResolution::Found(candidate);
        }
        saw_unsafe = true;
    }
    if saw_unsafe {
        BinaryResolution::UnsafeLauncher
    } else {
        BinaryResolution::Missing
    }
}

pub(super) async fn resolve_binary_state(binary: &str, refresh_path: bool) -> BinaryResolution {
    let path = resolved_path(refresh_path).await;
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir());
    let candidates = which::which_in_all(binary, Some(path), cwd)
        .map(|paths| paths.collect::<Vec<_>>())
        .unwrap_or_default();
    select_safe_candidate(candidates)
}

/// Resolve a CLI binary name to an absolute safe path against the resolved
/// PATH. Unsafe candidates are skipped rather than stopping at the first match.
pub async fn resolve_binary(binary: &str) -> Option<PathBuf> {
    match resolve_binary_state(binary, false).await {
        BinaryResolution::Found(path) => Some(path),
        BinaryResolution::Missing | BinaryResolution::UnsafeLauncher => None,
    }
}

/// Windows allows only native `.exe` launchers. `.com` is intentionally not
/// allowed: unlike `.exe`, it is ambiguous across PATH/PATHEXT environments.
fn is_windows_native_executable(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
}

/// Compatibility helper retained for callers/tests that only need to identify
/// the two classic Windows batch suffixes. Full resolution uses
/// `is_script_launcher`, which also rejects PowerShell, shell, and WSH forms.
#[cfg(test)]
fn is_windows_batch_shim(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|ext| ext.to_str()) else {
        return false;
    };
    matches!(ext.to_ascii_lowercase().as_str(), "cmd" | "bat")
}

/// Script and shell launcher suffixes are never accepted as executable
/// candidates. Extensionless Unix shebang binaries remain supported.
fn is_script_launcher(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|ext| ext.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "cmd"
            | "bat"
            | "ps1"
            | "sh"
            | "bash"
            | "zsh"
            | "fish"
            | "js"
            | "jse"
            | "vbs"
            | "vbe"
            | "wsf"
            | "wsc"
            | "wsh"
            | "hta"
    )
}

fn is_allowed_binary(path: &Path) -> bool {
    if cfg!(target_os = "windows") {
        is_windows_native_executable(path)
    } else {
        !is_script_launcher(path)
    }
}

pub(super) async fn resolved_path(refresh: bool) -> OsString {
    let cache = RESOLVED_PATH.get_or_init(|| Mutex::new(None));
    if !refresh {
        let mut cached = cache.lock().await;
        if let Some(path) = cached.as_ref() {
            return path.clone();
        }
        let path = resolve_fast_path();
        *cached = Some(path.clone());
        return path;
    }

    // Shell hydration is an explicit refresh operation. Never hold the cache
    // lock while a user's shell startup files execute.
    let path = resolve_resolved_path().await;
    *cache.lock().await = Some(path.clone());
    path
}

fn resolve_fast_path() -> OsString {
    #[cfg(unix)]
    {
        let inherited_path = std::env::var_os("PATH");
        let fallback = fallback_path();
        merge_resolved_paths(None, inherited_path.as_deref(), fallback.as_str())
    }

    #[cfg(not(unix))]
    {
        std::env::var_os("PATH").unwrap_or_default()
    }
}

/// Compute the PATH used for cold spawns and executable discovery.
///
/// Unix (macOS/Linux): a Finder/GUI-launched app inherits only the minimal
/// system PATH, so hydrate from the user's login shell and merge common
/// user-bin fallbacks.
///
/// Non-Unix (Windows): the registry PATH set by installers is already present
/// in the inherited process environment, so we take it directly — NEVER the
/// Unix login-shell fallback, whose colon-joined entries are invalid here.
#[cfg(unix)]
async fn resolve_resolved_path() -> OsString {
    let login_path = resolve_login_shell_path().await;
    let inherited_path = std::env::var_os("PATH");
    let fallback = fallback_path();
    let resolved = merge_resolved_paths(
        login_path.as_deref(),
        inherited_path.as_deref(),
        fallback.as_str(),
    );
    let entry_count = std::env::split_paths(&resolved).count();
    log::debug!(
        "Resolved agent CLI PATH: login_shell={}, inherited={}, entries={entry_count}",
        login_path.is_some(),
        inherited_path.is_some(),
    );
    resolved
}

#[cfg(not(unix))]
async fn resolve_resolved_path() -> OsString {
    std::env::var_os("PATH").unwrap_or_default()
}

#[cfg(unix)]
async fn resolve_login_shell_path() -> Option<String> {
    // Unit tests must not spawn the developer's interactive login shell (which
    // reads ~/.zshrc and can stall up to LOGIN_SHELL_PATH_TIMEOUT in non-TTY
    // test runs). Inherited PATH plus fallback_path() is deterministic and fast.
    if cfg!(test) {
        return None;
    }
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_string());
    const MARKER: &str = "VOICETYPR_PATH_PROBE_BOUNDARY";
    let script = format!("printf '%s\\n' '{MARKER}'; env; printf '%s\\n' '{MARKER}'");

    let mut command = Command::new(&shell);
    command.args(["-ilc", &script]);
    command.env("ZSH_TMUX_AUTOSTART", "false");
    apply_no_window(&mut command);

    let capture = run_isolated_command(command, None, LOGIN_SHELL_PATH_TIMEOUT, MAX_CAPTURE_BYTES)
        .await
        .ok()?;
    if !capture.status.success() || capture.stdout_truncated {
        // A truncated env dump may have lost the closing marker or the PATH
        // line itself; fall back to the inherited PATH instead.
        return None;
    }
    let stdout = String::from_utf8_lossy(&capture.stdout);
    extract_path_between_markers(&stdout, MARKER)
}

/// Extract the `PATH=...` line from the env block emitted between the two
/// marker lines. Handles optional double-quote wrapping some shells add.
#[cfg(unix)]
fn extract_path_between_markers(stdout: &str, marker: &str) -> Option<String> {
    let mut in_block = false;
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed == marker {
            in_block = !in_block;
            continue;
        }
        if in_block {
            if let Some(rest) = line.strip_prefix("PATH=") {
                return Some(rest.trim_matches('"').to_string());
            }
        }
    }
    None
}
#[cfg(unix)]
fn merge_resolved_paths(
    login_path: Option<&str>,
    inherited_path: Option<&OsStr>,
    fallback: &str,
) -> OsString {
    let mut entries = Vec::<PathBuf>::new();
    for path_list in [
        login_path.map(OsStr::new),
        inherited_path,
        Some(OsStr::new(fallback)),
    ]
    .into_iter()
    .flatten()
    {
        for entry in std::env::split_paths(path_list) {
            if !entry.as_os_str().is_empty() && !entries.contains(&entry) {
                entries.push(entry);
            }
        }
    }

    std::env::join_paths(entries).unwrap_or_else(|_| OsString::from(fallback))
}

/// Minimal fallback PATH when the login-shell probe fails or times out.
/// Covers the common user-bin locations so a typical install is still found.
#[cfg(any(unix, test))]
fn fallback_path() -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let mut entries: Vec<String> = vec![
        "/usr/bin".to_string(),
        "/bin".to_string(),
        "/usr/sbin".to_string(),
        "/sbin".to_string(),
        "/opt/homebrew/bin".to_string(),
        "/usr/local/bin".to_string(),
    ];
    if !home.is_empty() {
        entries.push(format!("{home}/.local/bin"));
        entries.push(format!("{home}/.bun/bin"));
    }
    entries.join(":")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_allowlist_rejects_windows_and_script_forms() {
        assert!(is_windows_native_executable(Path::new(
            "C:\\Tools\\claude.EXE"
        )));
        assert!(!is_windows_native_executable(Path::new(
            "C:\\Tools\\claude.COM"
        )));
        for path in [
            "C:\\Tools\\claude.cmd",
            "C:\\Tools\\claude.bat",
            "C:\\Tools\\claude.ps1",
            "C:\\Tools\\claude.sh",
            "C:\\Tools\\claude.vbs",
            "C:\\Tools\\claude.wsh",
        ] {
            assert!(is_script_launcher(Path::new(path)), "{path}");
        }
        assert!(!is_script_launcher(Path::new("/usr/local/bin/claude")));
    }

    #[test]
    fn resolver_continues_after_unsafe_candidate() {
        // Windows only accepts native `.exe` launchers; Unix accepts any
        // non-script candidate.
        let safe = if cfg!(target_os = "windows") {
            PathBuf::from("C:\\Tools\\claude.exe")
        } else {
            PathBuf::from("/tmp/claude")
        };
        let candidates = vec![PathBuf::from("/tmp/claude.cmd"), safe.clone()];
        assert_eq!(
            select_safe_candidate(candidates),
            BinaryResolution::Found(safe)
        );
        assert_eq!(
            select_safe_candidate([PathBuf::from("/tmp/claude.ps1")]),
            BinaryResolution::UnsafeLauncher
        );
        assert_eq!(
            select_safe_candidate(std::iter::empty::<PathBuf>()),
            BinaryResolution::Missing
        );
    }

    #[cfg(unix)]
    #[test]
    fn extract_path_between_markers_finds_path_line() {
        let marker = "VOICETYPR_PATH_PROBE_BOUNDARY";
        let stdout =
            format!("{marker}\nHOME=/home/user\nPATH=/usr/local/bin:/opt/homebrew/bin\n{marker}\n");
        assert_eq!(
            extract_path_between_markers(&stdout, marker).unwrap(),
            "/usr/local/bin:/opt/homebrew/bin"
        );
    }

    #[cfg(unix)]
    #[test]
    fn extract_path_between_markers_strips_quote_wrapping() {
        let marker = "VOICETYPR_PATH_PROBE_BOUNDARY";
        let stdout = format!("{marker}\nPATH=\"/usr/local/bin:/bin\"\n{marker}\n");
        assert_eq!(
            extract_path_between_markers(&stdout, marker).unwrap(),
            "/usr/local/bin:/bin"
        );
    }
    #[cfg(unix)]
    #[test]
    fn resolved_path_merges_login_inherited_and_fallback_entries() {
        let merged = merge_resolved_paths(
            Some("/login/bin:/shared/bin"),
            Some(OsStr::new("/inherited/bin:/shared/bin")),
            "/fallback/bin:/inherited/bin",
        );
        let entries = std::env::split_paths(&merged).collect::<Vec<_>>();

        assert_eq!(
            entries,
            vec![
                PathBuf::from("/login/bin"),
                PathBuf::from("/shared/bin"),
                PathBuf::from("/inherited/bin"),
                PathBuf::from("/fallback/bin"),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn fast_path_uses_inherited_and_fallback_entries_without_shell_hydration() {
        let expected = merge_resolved_paths(
            None,
            std::env::var_os("PATH").as_deref(),
            fallback_path().as_str(),
        );
        assert_eq!(resolve_fast_path(), expected);
    }

    #[test]
    fn fallback_path_includes_common_user_bins() {
        let path = fallback_path();
        assert!(path.contains("/opt/homebrew/bin"));
        assert!(path.contains("/usr/local/bin"));
        // HOME-dependent entries are present when HOME is set (it is in tests).
        if let Ok(home) = std::env::var("HOME") {
            if !home.is_empty() {
                assert!(path.contains(&format!("{home}/.local/bin")));
                assert!(path.contains(&format!("{home}/.bun/bin")));
            }
        }
    }

    // ─── resolver PATH lookup (current-platform, temp fixture) ───────────────
    //
    // `resolve_binary` delegates its current-platform PATH lookup to
    // `which::which_in(binary, Some(path), cwd)` — permission-aware on Unix —
    // then REJECTS any `.cmd`/`.bat` batch shim before `Command::new`. These
    // defend that lookup against a temp executable fixture with an INJECTED
    // PATH string, so the global PATH env is never mutated (racy across
    // concurrent tests) and the ~8s login-shell probe is never triggered.

    /// On-disk fixture name `which` matches on the current platform: `.exe` on
    /// Windows (found via PATHEXT), bare name on Unix.
    fn resolver_fixture_name(base: &str) -> String {
        if cfg!(windows) {
            format!("{base}.exe")
        } else {
            base.to_string()
        }
    }

    /// Write a fixture file; on Unix it MUST carry the executable bit or the
    /// permission-aware lookup correctly rejects it.
    fn write_resolver_fixture(path: &std::path::Path) {
        std::fs::write(path, b"#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(path, perms).unwrap();
        }
    }

    #[test]
    fn which_in_resolves_executable_on_injected_path() {
        // The resolver's primitive resolves a real on-disk executable against
        // an explicit PATH. Inject ONLY the temp dir as the PATH.
        let dir = tempfile::TempDir::new().unwrap();
        let name = resolver_fixture_name("voicetypr-resolver-fixture");
        let bin = dir.path().join(&name);
        write_resolver_fixture(&bin);

        let path = std::env::join_paths(std::iter::once(dir.path())).unwrap();
        let resolved = which::which_in(&name, Some(path), dir.path());
        assert_eq!(resolved.unwrap(), bin);
    }

    #[test]
    fn which_in_returns_err_when_binary_not_on_injected_path() {
        // A miss surfaces an error; the resolver maps this to `None` (`.ok()`)
        // so the caller treats the CLI as "not installed".
        let dir = tempfile::TempDir::new().unwrap();
        let path = std::env::join_paths(std::iter::once(dir.path())).unwrap();
        let resolved = which::which_in("voicetypr-not-a-real-cli-xyz", Some(path), dir.path());
        assert!(resolved.is_err());
    }

    #[cfg(unix)]
    #[test]
    fn which_in_skips_non_executable_match_on_unix() {
        // Permission-aware on Unix: a same-named file WITHOUT the execute bit
        // must NOT resolve. A naive `Path::is_file()` replacement would wrongly
        // return it — this guards the resolver's delegated primitive.
        let dir = tempfile::TempDir::new().unwrap();
        let name = "voicetypr-resolver-noexec";
        let bin = dir.path().join(name);
        std::fs::write(&bin, b"not executable").unwrap();
        // Deliberately leave mode 0o644 (no execute bit).
        let path = std::env::join_paths(std::iter::once(dir.path())).unwrap();
        let resolved = which::which_in(name, Some(path), dir.path());
        assert!(resolved.is_err());
    }

    // ─── extension policy: reject `.cmd`/`.bat` shims before Command::new ────
    //
    // `resolve_binary` post-filters its `which_in` result so a Windows batch
    // shim (`.cmd`/`.bat`) never reaches `Command::new` — executing it would
    // hand the child's argv to `cmd.exe`'s batch parser. The policy is a pure,
    // platform-independent string test on the extension; these pin it
    // case-insensitively without depending on Windows or a real shim on disk.

    #[test]
    fn batch_shim_extensions_are_rejected_case_insensitively() {
        // `.cmd`/`.bat` in ANY casing are the rejected batch extensions.
        assert!(is_windows_batch_shim(Path::new("C:\\Tools\\claude.cmd")));
        assert!(is_windows_batch_shim(Path::new("C:\\Tools\\claude.CMD")));
        assert!(is_windows_batch_shim(Path::new("C:\\Tools\\claude.Cmd")));
        assert!(is_windows_batch_shim(Path::new(
            "/usr/local/bin/claude.bat"
        )));
        assert!(is_windows_batch_shim(Path::new(
            "/usr/local/bin/claude.Bat"
        )));
        assert!(is_windows_batch_shim(Path::new(
            "/usr/local/bin/claude.BAT"
        )));
    }

    #[test]
    fn native_executable_extensions_pass_the_policy() {
        // Native executables and mixed-case variants are NOT batch shims.
        assert!(!is_windows_batch_shim(Path::new("C:\\Tools\\claude.exe")));
        assert!(!is_windows_batch_shim(Path::new("C:\\Tools\\claude.EXE")));
        assert!(!is_windows_batch_shim(Path::new("C:\\Tools\\claude.Exe")));
        assert!(!is_windows_batch_shim(Path::new("C:\\Tools\\edit.com")));
        assert!(!is_windows_batch_shim(Path::new("C:\\Tools\\edit.COM")));
    }

    #[test]
    fn extensionless_path_passes_the_policy() {
        // An extensionless binary (the Unix shape: `claude`, `pi`, `omp`) is
        // never a batch shim.
        assert!(!is_windows_batch_shim(Path::new("/usr/local/bin/claude")));
        assert!(!is_windows_batch_shim(Path::new("claude")));
        assert!(!is_windows_batch_shim(Path::new("/usr/local/bin/omp")));
    }

    #[test]
    fn batch_shim_policy_is_specific_to_cmd_and_bat() {
        // Only `.cmd`/`.bat` are rejected. Unrelated extensions, a `.cmd`-like
        // substring in the FILE NAME, and a trailing non-shim extension all
        // pass — guards against an over-broad or over-eager relaxation.
        assert!(!is_windows_batch_shim(Path::new("C:\\Tools\\claude.ps1")));
        assert!(!is_windows_batch_shim(Path::new("C:\\Tools\\claude.sh")));
        assert!(!is_windows_batch_shim(Path::new(
            "C:\\Tools\\claude.cmd-backup"
        )));
        // `cmd.bat.txt` → final extension is `.txt`, not a shim.
        assert!(!is_windows_batch_shim(Path::new("C:\\Tools\\cmd.bat.txt")));
    }

    #[test]
    fn which_result_then_policy_rejects_bat_shim_fixture() {
        // Integration guard: a `.bat` file that `which_in` WOULD resolve is
        // still rejected once the resolver's filter runs, so no batch file can
        // reach Command::new. The `.bat` name is taken literally on every
        // platform (on Unix `which` matches the whole name; on Windows via
        // PATHEXT), so the fixture resolves and the policy then rejects it.
        let dir = tempfile::TempDir::new().unwrap();
        let name = "voicetypr-shim-fixture.bat";
        let bin = dir.path().join(name);
        write_resolver_fixture(&bin);
        let path = std::env::join_paths(std::iter::once(dir.path())).unwrap();
        let resolved = which::which_in(name, Some(path), dir.path()).unwrap();
        assert_eq!(resolved, bin);
        // …the resolver's extension policy rejects it as a batch shim.
        assert!(is_windows_batch_shim(&resolved));
    }
}
