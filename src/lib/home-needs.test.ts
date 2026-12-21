import { describe, expect, it } from "vitest";
import { homeNeeds, homeTips } from "./home-needs";

const ready = { label: "Ready", ready: true };
const none = { kept: [], updateVersion: null, status: ready, accessibilityMissing: false };

describe("homeNeeds", () => {
  it("is empty when nothing needs the user", () => {
    expect(homeNeeds(none)).toEqual([]);
  });
  it("lists a language the source can't honour with the switch that fixes it, or Models when none is ready", () => {
    const alternative = { engine: "whisper" as const, model: "large-v3", label: "Whisper Large v3" };
    const notice = { title: "Base (English) can't transcribe German", description: "It writes English instead.", action: { label: "Use Whisper Large v3 for German", alternative } };
    expect(homeNeeds({ ...none, language: notice })).toEqual([
      { id: "language", icon: "language", title: notice.title, description: notice.description, button: "Use Whisper Large v3 for German", action: { kind: "use_source", engine: "whisper", model: "large-v3" } },
    ]);
    expect(homeNeeds({ ...none, language: { ...notice, action: null } })[0]).toMatchObject({ button: "Choose a model", action: { kind: "screen", screen: "transcription" } });
  });
  it("does not treat a model download as a problem", () => {
    expect(homeNeeds({ ...none, status: { label: "Downloading", ready: false, pending: true, screen: "transcription" } })).toEqual([]);
  });
  it("orders kept recordings, update, then setup problems", () => {
    const rows = homeNeeds({
      kept: [{ id: "a", engine_short: "Soniox", alt_engine_short: null, alt_engine_id: null, remaining_ms: 61_000, busy: false }],
      updateVersion: "2.1.0",
      status: { label: "No model yet", ready: false, screen: "transcription" },
      accessibilityMissing: true,
    });
    expect(rows.map((row) => row.id)).toEqual(["kept:a", "update", "source", "accessibility"]);
    expect(rows[0].description).toContain("2 more minutes");
    expect(rows[0].action).toEqual({ kind: "retry", id: "a", engine: null });
  });
  it("puts setup left for later before what it would have set up, reopening setup where it was left", () => {
    const rows = homeNeeds({ ...none, setupLeftAt: "your shortcut", status: { label: "No model yet", ready: false, screen: "transcription" } });
    expect(rows.map((row) => row.id)).toEqual(["setup", "source"]);
    expect(rows[0]).toMatchObject({ title: "Finish setting up", description: "Pick up where you left off: your shortcut.", button: "Continue setup", action: { kind: "setup" } });
  });
  it("disables the update row while installing and offers Restart once installed", () => {
    const [installing] = homeNeeds({ ...none, updateVersion: "2.1.0", updateInstall: "installing" });
    expect(installing).toMatchObject({ button: "Installing…", disabled: true, action: { kind: "install" } });
    const [prompting] = homeNeeds({ ...none, updateVersion: "2.1.0", updateInstall: "prompting" });
    expect(prompting.disabled).toBe(true);
    const [pending] = homeNeeds({ ...none, updateVersion: "2.1.0", updateInstall: "restart_pending" });
    expect(pending).toMatchObject({ button: "Restart", action: { kind: "restart" } });
    expect(pending.disabled).toBeUndefined();
  });
  it("says no speech was heard for a no-speech recording, however long it is kept", () => {
    const saved = { id: "a", engine_short: "Whisper Base", alt_engine_short: null, alt_engine_id: null, remaining_ms: 7 * 24 * 60 * 60 * 1000, busy: false, kind: "no_speech" as const };
    const [row] = homeNeeds({ ...none, kept: [saved] });
    expect(row.description).toBe("No speech heard. Audio kept for 7 more days.");
    expect(row.description).not.toContain("couldn't finish");
    expect(row.button).toBe("Transcribe anyway");
    const [temporary] = homeNeeds({ ...none, kept: [{ ...saved, remaining_ms: 20_000 }] });
    expect(temporary.description).toBe("No speech heard. Audio kept temporarily for 30 seconds.");
    const [failedRetry] = homeNeeds({ ...none, kept: [{ ...saved, remaining_ms: 20_000, retry_failed: true }] });
    expect(failedRetry).toMatchObject({ title: "Whisper Base couldn't transcribe this", description: "Recording kept. Audio kept temporarily for 30 seconds.", button: "Retry again" });
  });
  it("says a rejected key was the reason a recording was kept", () => {
    const [row] = homeNeeds({ ...none, kept: [{ id: "a", engine_short: "Soniox", alt_engine_short: null, alt_engine_id: null, remaining_ms: 600_000, busy: false, kind: "key_rejected" }] });
    expect(row.description).toBe("Soniox rejected the key. Update it in Transcription, then retry. Audio kept for 10 more minutes.");
    expect(row.button).toBe("Retry");
  });
  it("says a cut-short recording kept only its start, and retries it on the current model", () => {
    const [row] = homeNeeds({ ...none, kept: [{ id: "a", engine_short: "Parakeet", alt_engine_short: "Whisper", alt_engine_id: "base", remaining_ms: 7 * 24 * 3_600_000, busy: false, kind: "incomplete" }] });
    expect(row.description).toBe("Recording cut short. Only the audio before that was kept. Audio kept for 7 more days.");
    expect(row).toMatchObject({ button: "Retry", action: { kind: "retry", id: "a", engine: null } });
  });
  it("disables Retry while a retry is running", () => {
    const [row] = homeNeeds({ ...none, kept: [{ id: "a", engine_short: "X", alt_engine_short: null, alt_engine_id: null, remaining_ms: 1000, busy: true }] });
    expect(row.disabled).toBe(true);
    expect(row.discard).toEqual({ kind: "discard", id: "a" });
  });
  it("does not promise days of storage for an incomplete take whose index failed", () => {
    const [row] = homeNeeds({ ...none, kept: [{ id: "a", engine_short: "Whisper", alt_engine_short: null, alt_engine_id: null, remaining_ms: 604_800_000, busy: false, kind: "incomplete", partial: { captured_ms: 14_700, disk_full: true }, unsaved: true, retry_failed: true }] });
    expect(row.description).toBe("Disk full. Recording incomplete. 0:14 of audio survived. Only part may be available. It may not survive quitting.");
    expect(row.button).toBe("Retry again");
  });
  it("keeps Discard available while audio is finalizing, but not Retry", () => {
    const [row] = homeNeeds({ ...none, kept: [{ id: "a", engine_short: "Parakeet", alt_engine_short: "Parakeet", alt_engine_id: "v3", remaining_ms: 1000, busy: false, retry_ready: false }] });
    expect(row).toMatchObject({ button: "Finishing…", disabled: true, discard: { kind: "discard", id: "a" } });
  });
});

describe("homeTips", () => {
  it("shows each tip only when it applies", () => {
    expect(homeTips({ polishOn: false, dictionaryEmpty: true }).map((tip) => tip.id)).toEqual(["polish", "dictionary"]);
    expect(homeTips({ polishOn: true, dictionaryEmpty: true }).map((tip) => tip.id)).toEqual(["dictionary"]);
    expect(homeTips({ polishOn: false, dictionaryEmpty: false }).map((tip) => tip.id)).toEqual(["polish"]);
    expect(homeTips({ polishOn: true, dictionaryEmpty: false })).toEqual([]);
  });
  it("waits for unknown state instead of guessing", () => {
    expect(homeTips({ polishOn: null, dictionaryEmpty: null })).toEqual([]);
  });
});
