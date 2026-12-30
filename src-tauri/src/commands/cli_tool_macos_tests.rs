use super::macos::*;
use super::MACOS_SHIM_PATH;
use std::os::unix::fs::{symlink, PermissionsExt};

#[test]
fn classifies_absent_managed_and_foreign_targets() {
    let dir = tempfile::tempdir().unwrap();

    // Absent: safe to install.
    assert!(matches!(
        classify(&dir.path().join("missing")),
        Ownership::Absent
    ));

    // Our own shim is recognized as managed (safe to reinstall/remove).
    let managed = dir.path().join("voicetypr");
    std::fs::write(
        &managed,
        build_shim("/Applications/Voicetypr.app/Contents/MacOS/voicetypr"),
    )
    .unwrap();
    assert!(matches!(classify(&managed), Ownership::Managed));

    // A foreign command without the marker is left untouched.
    let foreign = dir.path().join("foreign");
    std::fs::write(&foreign, "#!/bin/sh\necho hello\n").unwrap();
    assert!(matches!(classify(&foreign), Ownership::Foreign));

    // A symlink to an unrelated file is foreign.
    let link = dir.path().join("link-foreign");
    symlink(&foreign, &link).unwrap();
    assert!(matches!(classify(&link), Ownership::Foreign));

    // Any symlink — even one pointing at our own shim — is classified Foreign
    // so install/uninstall never follows symlinks.
    let link_ours = dir.path().join("link-ours");
    symlink(&managed, &link_ours).unwrap();
    assert!(matches!(classify(&link_ours), Ownership::Foreign));

    // A dangling symlink must NOT be silently written through -> foreign.
    let dangling = dir.path().join("dangling");
    symlink(dir.path().join("does-not-exist"), &dangling).unwrap();
    assert!(matches!(classify(&dangling), Ownership::Foreign));

    // A directory is foreign (we must not `cp` a file over it).
    let subdir = dir.path().join("subdir");
    std::fs::create_dir(&subdir).unwrap();
    assert!(matches!(classify(&subdir), Ownership::Foreign));
}

#[test]
fn foreign_file_merely_containing_the_marker_phrase_is_foreign() {
    let dir = tempfile::tempdir().unwrap();

    let cases: &[(&str, &str)] = &[
        (
            "comment",
            "#!/bin/sh\n# not managed by Voicetypr — my wrapper\necho hi\n",
        ),
        ("echo", "#!/bin/sh\necho \"managed by Voicetypr\"\n"),
        (
            "right-comment-wrong-body",
            "#!/bin/sh\n# Voicetypr CLI launcher (managed by Voicetypr; reinstall from Settings). Do not edit.\nrm -rf ~\n",
        ),
        ("mid-line", "#!/bin/sh\n# notmanaged by Voicetyprx\necho hi\n"),
    ];
    for &(name, body) in cases {
        let f = dir.path().join(name);
        std::fs::write(&f, body).unwrap();
        assert!(
            matches!(classify(&f), Ownership::Foreign),
            "case `{name}` must classify as Foreign, not Managed"
        );
    }
}

#[test]
fn reports_current_stale_and_foreign_command_health() {
    let dir = tempfile::tempdir().unwrap();
    let command = dir.path().join("voicetypr");
    let current_exe = "/Applications/Voicetypr.app/Contents/MacOS/voicetypr";

    std::fs::write(&command, build_shim(current_exe)).unwrap();
    let current = status_for(&command, Some(current_exe));
    assert!(current.installed);
    assert!(current.manageable);
    assert!(current.compatible);
    assert_eq!(
        current.command_version.as_deref(),
        Some(env!("CARGO_PKG_VERSION"))
    );
    assert!(current.detail.is_none());

    let stale = status_for(
        &command,
        Some("/Applications/Other Voicetypr.app/Contents/MacOS/voicetypr"),
    );
    assert!(stale.installed);
    assert!(stale.manageable);
    assert!(!stale.compatible);
    assert!(stale.command_version.is_none());
    assert!(stale
        .detail
        .as_deref()
        .is_some_and(|detail| detail.contains("Repair")));

    std::fs::write(&command, "#!/bin/sh\necho foreign\n").unwrap();
    let foreign = status_for(&command, Some(current_exe));
    assert!(foreign.installed);
    assert!(!foreign.manageable);
    assert!(!foreign.compatible);
    assert!(foreign
        .detail
        .as_deref()
        .is_some_and(|detail| detail.contains("not overwrite")));
}

#[test]
fn build_shim_carries_the_marker() {
    let shim = build_shim("/some/exe");
    assert!(shim.starts_with("#!/bin/sh\n"));
    assert!(
        shim.contains(SHIM_MARKER),
        "shim must embed the managed marker so ownership can be verified"
    );
}

#[test]
fn admin_install_script_replaces_atomically_and_rejects_symlinks() {
    let script = admin_install_script("/tmp/voicetypr-cli-shim-abc", MACOS_SHIM_PATH);
    assert!(script.contains("test ! -L '/usr/local/bin/voicetypr'"));
    assert!(script.contains("mktemp '/usr/local/bin/.voicetypr.XXXXXX'"));
    assert!(script.contains("install -m 755 '/tmp/voicetypr-cli-shim-abc' \"$stage\""));
    assert!(script.contains("mv -f \"$stage\" '/usr/local/bin/voicetypr'"));
    assert!(!script.contains(" cp "), "must not use non-atomic cp");
    assert!(
        !script.contains("chmod "),
        "must not chmod existing path in place"
    );
}

#[test]
fn direct_install_is_atomic_and_refuses_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let staged = dir.path().join("staged");
    let shim = build_shim("/Applications/Voicetypr.app/Contents/MacOS/voicetypr");
    std::fs::write(&staged, &shim).unwrap();

    // Installing to an absent target writes an executable regular file.
    let target = dir.path().join("voicetypr");
    install_direct_to(staged.to_str().unwrap(), &target).unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), shim);
    let mode = std::fs::symlink_metadata(&target)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o755);

    // Installing over a symlink must fail closed without touching the link target.
    let victim = dir.path().join("victim");
    std::fs::write(&victim, "original").unwrap();
    let link_target = dir.path().join("link-voicetypr");
    symlink(&victim, &link_target).unwrap();
    assert!(install_direct_to(staged.to_str().unwrap(), &link_target).is_err());
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "original");
}
