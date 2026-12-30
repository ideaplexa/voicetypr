import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const read = (file: string) => {
  const source = readFileSync(`src-tauri/src/${file}`, "utf8");
  if (file === "commands/audio.rs") {
    return [
      source,
      readFileSync("src-tauri/src/commands/audio_start_command.rs", "utf8"),
      readFileSync("src-tauri/src/commands/audio_stop_command.rs", "utf8"),
    ].join("\n");
  }
  if (file !== "commands/audio_stop_exec.rs") return source;
  return [
    source,
    ...["execution", "preparation", "transcription_task", "delivery", "transcription_failure"].map(
      (part) => readFileSync(`src-tauri/src/commands/audio_stop_exec/${part}.rs`, "utf8"),
    ),
  ].join("\n");
};
const section = (source: string, start: string, end: string) =>
  source.slice(source.indexOf(start), source.indexOf(end, source.indexOf(start)));

describe("recording system ownership contracts", () => {
  it("keeps terminal ONNX shutdown and bounded recovery in exit teardown order", () => {
    const lib = read("lib.rs");
    const exitDispatch = section(
      lib,
      "tauri::RunEvent::Exit =>",
      "tauri::RunEvent::Reopen",
    );
    expect(exitDispatch).toContain("app_exit::on_exit(app_handle)");
    const appExit = read("app_exit.rs");
    const onExitStart = appExit.indexOf("pub(crate) fn on_exit(");
    expect(onExitStart).toBeGreaterThan(-1);
    const exit = appExit.slice(onExitStart);
    const steps = [
      "audio::vad_shadow::set_exit_cleanup(",
      "audio::vad_shadow::begin_shutdown()",
      "close_dictation_for_exit()",
      "recording::onboarding_try::forget_on_exit()",
      "cache.lock().await.clear()",
      "tokio::time::timeout(Duration::from_secs(2), parakeet.shutdown()).await",
      "vad_quit.drain()",
      "remote.lock().await.stop().await",
      "audio::vad_shadow::restore_media_once()",
      "recording::kept::cleanup()",
      "ai_lifecycle::cancel_recording()",
      "product_analytics::shutdown()",
      "drain_clipboard_for_exit(clipboard_exit_started)",
      "vad_quit.finish_restart(app_handle)",
      "vad_quit.finish()",
    ];
    let previous = -1;
    for (const step of steps) {
      const position = exit.indexOf(step);
      expect(position, step).toBeGreaterThan(previous);
      previous = position;
    }
    expect(read("recording/kept_blocking.rs")).toContain(
      "const EXIT_BUDGET: Duration = Duration::from_secs(2)",
    );
    expect(read("parakeet/manager.rs")).toContain("self.onnx.shutdown().await");
    expect(lib).toContain(".run_return(");
    const windowEvents = read("app_setup.rs");
    expect(windowEvents).toContain("tauri::WindowEvent::CloseRequested");
    expect(windowEvents).toContain("// Refresh the tray icon");
    expect(windowEvents).not.toContain("close_dictation_for_exit");
    expect(windowEvents).not.toContain("drain_clipboard_for_exit");
    expect(lib.indexOf("audio::vad_shadow::finish_event_loop(exit_code)")).toBeGreaterThan(
      lib.indexOf("tauri::RunEvent::Exit =>"),
    );
    expect(lib).not.toContain(".run(|app_handle, event|");
    const vad = read("audio/vad_shadow.rs");
    expect(vad).toContain("const DRAIN_TIMEOUT: Duration = Duration::from_millis(250)");
    expect(vad).toContain("const EXIT_TIMEOUT: Duration = Duration::from_secs(8)");
    const recovery = read("recording/kept_blocking.rs");
    expect(recovery).toContain('.name("recovery-exit".into())');
    expect(recovery).toContain("owned.preserve_on_exit_until(deadline)");
  });

  it("uses platform stream capabilities inside generation-owned capture construction", () => {
    const construct = section(
      read("commands/audio_start.rs"),
      "pub(super) fn construct(",
      "fn stop_owned",
    );
    const owned = construct.indexOf(".with_active(");
    expect(owned).toBeGreaterThan(-1);
    expect(construct.indexOf("EngineStreamCapabilities::for_engine(")).toBeGreaterThan(owned);
    expect(construct).toContain(".supports_streaming");
    // One seam says which cloud providers stream; OpenAI and Gemini each need consent.
    expect(construct).toContain("CloudProvider::realtime(");
    expect(construct).toContain("setup.preview.opt_ins");
    expect(construct).not.toContain('"soniox" | "deepgram"');
    expect(construct).toContain("let streamable = !setup.preview.audio_clip && direct && supported;");
    expect(construct).toContain("streamable && (setup.preview.tap || realtime)");
    expect(construct).toContain("(setup.preview.engine || realtime) && supported");
    expect(construct).toContain("let tap = streamable && setup.preview.tap || factory.is_some();");
  });

  it("switches microphones through cancellation, not a bare recorder stop", () => {
    const source = section(
      read("commands/settings_system.rs"),
      "pub async fn set_audio_device",
      "pub async fn get_autostart_status",
    );
    expect(source).toContain("TakeId::new(generation)");
    expect(source).toContain(".cancel_if_current(app.clone())");
    expect(source).not.toContain("recorder.stop_recording()");
    const command = section(
      read("commands/audio.rs"),
      "pub async fn cancel_recording",
      "mod island_recovery_tests;",
    );
    expect(command).toContain("cancel_cleanup::cancel(app).await");
    const cancel = read("commands/audio_cancel.rs");
    expect(cancel).toMatch(/current_recording_path[\s\S]*?\.take\(cancel_generation\)/);
    expect(cancel).toMatch(/capture_files[\s\S]*?\.take\(cancel_generation\)/);
    expect(cancel).toContain("files.writer_stopped(");
    expect(cancel).toContain("cancel_generation(&app, cancel_generation)");
    expect(cancel).not.toContain("discard_generation(&app, cancel_generation)");
    expect(cancel).not.toContain("stop_recording_with_post_roll");
    expect(read("commands/audio_stop_exec.rs")).toContain(
      "StopInFlightGuard::try_acquire(app_state.stop_in_flight.clone(), task_generation)",
    );
  });

  it("stops the one take it snapshotted in the publication lock", () => {
    const audio = read("commands/audio.rs");
    const entry = section(audio, "async fn stop_recording_with_mode_at", "pub(crate) async fn stop_take");
    expect(entry).toContain("app_state.pending_start.current_take(&app_state)");
    expect(entry).not.toContain("current_recording_generation()");
    const wrapper = section(audio, "pub(crate) async fn stop_take", "enum StopAction");
    expect(wrapper).not.toContain("current_recording_generation()");
    const stop = section(
      read("commands/audio_stop_exec.rs"),
      "async fn stop_take_with_action",
      "let context_finish",
    );
    expect(stop).not.toContain("current_recording_generation()");
    expect(stop).toContain("crate::context_capture::stop(task_generation)");
  });

  it("ties the saved recording copy to its take until History records it", () => {
    const stopExec = read("commands/audio_stop_exec.rs");
    const save = section(stopExec, "let mut recording_file =", "Clean up the task-owned temp recording");
    expect(save).toContain("let mut saved_copy = UnrecordedCopy::new(&app_for_task, recording_file.clone());");
    const task = stopExec.slice(stopExec.indexOf("let mut recording_file ="));
    expect(task.match(/&mut saved_copy,/g)).toHaveLength(3);
    expect(task).not.toMatch(/saved_copy\.recorded\(\)/);
  });

  it("invalidates normalized config on command select/deselect/removal and tray source changes", () => {
    const remote = read("commands/remote_servers.rs");
    expect(section(remote, "pub async fn remove_remote_server", "fn apply_server_update"))
      .toContain("invalidate_recording_config_cache(&app).await");
    expect(section(remote, "pub async fn set_active_remote_server", "pub async fn get_active_remote_server"))
      .toContain("selection::select(");
    const tray = section(read("commands/settings_system.rs"), "pub async fn set_model_from_tray", "pub async fn set_audio_device");
    expect(tray).toContain("Selection::TrayPeer(id)");
    expect(tray).toContain("Selection::TrayModel(&model_name)");
    expect(tray).toContain("select(");
    const selection = section(read("commands/remote_selection.rs"), "async fn select(", "async fn publish_command(");
    expect(selection).toContain("invalidate_recording_config_cache(app).await");
  });
});
