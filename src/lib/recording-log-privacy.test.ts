import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
describe('recording log privacy', () => {
  it('never sends recording paths or filenames to logging calls', () => {
    const source = [
      'audio',
      'audio_start_command',
      'audio_stop_command',
      'audio_config',
      'audio_history',
      'audio_history/audio',
      'audio_history/entries',
      'audio_history/files',
      'audio_history/retranscription',
      'audio_history/rows',
      'audio_lan',
      'audio_lifecycle',
      'audio_outcomes',
      'audio_stop',
      'audio_stop_exec',
      'audio_stop_exec/execution',
      'audio_stop_exec/preparation',
      'audio_stop_exec/transcription_task',
      'audio_stop_exec/delivery',
      'audio_stop_exec/transcription_failure',
      'audio_upload',
      'audio_upload/types',
      'audio_upload/diarization',
      'audio_upload/pipeline',
      'audio_upload/commands',
    ]
      .map(file => readFileSync(`src-tauri/src/commands/${file}.rs`, 'utf8')).join('\n');
    const calls: string[] = [];
    for (const match of source.matchAll(/(?:log::(?:info|warn|error|debug|trace)!|log_with_context|log_file_operation)\(/g)) {
      let depth = 1, quoted = false, escaped = false, end = match.index + match[0].length;
      for (; end < source.length && depth; end++) {
        const c = source[end];
        if (quoted) { if (escaped) escaped = false; else if (c === '\\') escaped = true; else if (c === '"') quoted = false; }
        else if (c === '"') quoted = true;
        else if (c === '(') depth++;
        else if (c === ')') depth--;
      }
      calls.push(source.slice(match.index, end));
    }
    const leaks = calls.filter(call => {
      // String literals alone can mention files; sensitive values cannot be arguments.
      const args = call.replace(/"(?:[^"\\]|\\.)*"/g, '""');
      return /\b(?:audio_path|audio_path_str|normalized_path|dest_path|filename|file_name|path|window_title)\b/.test(args);
    });
    expect(leaks).toEqual([]);
  });
});
