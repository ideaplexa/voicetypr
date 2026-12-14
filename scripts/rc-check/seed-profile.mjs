#!/usr/bin/env node
// Seed the settings of a test build's own profile so it starts hidden, never
// updates or launches at login, makes no sound, and accepts `dictate take`.
// Refuses the real Voicetypr identifier and any profile it did not create.
//
//   node scripts/rc-check/seed-profile.mjs --identifier com.ideaplexa.voicetypr.rccheck \
//     --engine whisper --model base.en [--whisper-model <ggml file to link>] [--live-preview]
import { copyFileSync, existsSync, mkdirSync, readFileSync, symlinkSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { appDataDir, parseArgs } from "./lib.mjs";

const REAL = "com.ideaplexa.voicetypr";
const MARKER = "rc_check_profile";
const args = parseArgs(process.argv.slice(2), {
  values: new Set(["identifier", "engine", "model", "whisper-model"]),
  flags: new Set(["live-preview"]),
});
if (!args.identifier || !args.engine || !args.model) {
  console.error("seed-profile: --identifier, --engine and --model are required");
  process.exit(2);
}
if (args.identifier === REAL || !args.identifier.startsWith(`${REAL}.`)) {
  console.error(`seed-profile: use your own identifier under ${REAL}.*, never the real one`);
  process.exit(2);
}

const dir = appDataDir(args.identifier);
const settingsPath = join(dir, "settings");
if (existsSync(settingsPath) && JSON.parse(readFileSync(settingsPath, "utf8"))[MARKER] !== true) {
  console.error("seed-profile: that profile was not made by this script; leaving it alone");
  process.exit(2);
}
mkdirSync(join(dir, "models"), { recursive: true });
if (args["whisper-model"]) {
  const target = join(dir, "models", `${args.model}.bin`);
  if (!existsSync(target)) {
    try {
      symlinkSync(resolve(args["whisper-model"]), target);
    } catch {
      copyFileSync(resolve(args["whisper-model"]), target);
    }
  }
}
const settings = {
  [MARKER]: true,
  onboarding_completed: true,
  current_model: args.model,
  current_model_engine: args.engine,
  speech_language: "en",
  transcription_mode: args["live-preview"] ? "live_preview" : "regular",
  allow_cli_dictation: true,
  launch_at_startup: false,
  check_updates_automatically: false,
  play_sound_on_recording: false,
  play_sound_on_transcription_complete: false,
  play_sound_on_paste_success: false,
  pause_media_during_recording: false,
  pill_indicator_mode: "never",
  save_recordings: false,
  ai_enabled: false,
};
writeFileSync(settingsPath, JSON.stringify(settings, null, 2));
console.log(`seed-profile: ${args.identifier} seeded (${args.engine})`);
