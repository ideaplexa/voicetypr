import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

// Calls whose text reaches the log: log lines, and the error strings this file
// returns, which its callers log.
function calls(source: string, pattern: RegExp): string[] {
  const found: string[] = [];
  for (const match of source.matchAll(pattern)) {
    let depth = 1, quoted = false, escaped = false, end = match.index + match[0].length;
    for (; end < source.length && depth; end++) {
      const c = source[end];
      if (quoted) { if (escaped) escaped = false; else if (c === '\\') escaped = true; else if (c === '"') quoted = false; }
      else if (c === '"') quoted = true;
      else if (c === '(') depth++;
      else if (c === ')') depth--;
    }
    found.push(source.slice(match.index, end));
  }
  return found;
}

describe('Whisper Vulkan sidecar log privacy', () => {
  it('never puts a file path in a log line or an error string', () => {
    const file = readFileSync('src-tauri/src/whisper/gpu_sidecar.rs', 'utf8');
    const source = file.slice(0, file.indexOf('#[cfg(test)]\nmod tests'));
    const leaks = calls(source, /(?:log::(?:info|warn|error|debug|trace)!|format!)\(/g).filter(call => {
      const args = call.replace(/"(?:[^"\\]|\\.)*"/g, '""');
      const inline = [...call.matchAll(/\{(\w+)[^}]*\}/g)].map(m => m[1]).join(' ');
      return /\b\w*(?:path|searched|tried)\w*\b|\.display\(\)/.test(`${args} ${inline}`);
    });
    expect(leaks).toEqual([]);
  });
});
