import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

// Without this the Windows keyboard hook hears nothing while a Voicetypr window
// has focus (wry#1761); the CI hotkey smoke proves the effect on a real runner.
describe('Windows device events', () => {
  it('are turned off on Windows so the keyboard hook hears our own windows', () => {
    const source = readFileSync('src-tauri/src/lib.rs', 'utf8').replace(/\r\n/g, '\n');
    expect(source).toMatch(
      /#\[cfg\(target_os = "windows"\)\]\n\s*\{\n\s*builder = builder\.device_event_filter\(tauri::DeviceEventFilter::Always\);/,
    );
  });
});
