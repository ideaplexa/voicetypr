import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';

// Every value this file puts in a log line or an error string (its callers log
// those), each audited to carry no file path and no transcript. A new argument
// fails here until someone checks it and adds it.
const AUDITED = new Set([
  'err', // io and spawn errors: no path in their text
  'err.classify()',
  'err.column()',
  'encode_ms', // numeric warm-probe encode duration in ms
  'error', // strings built in this file
  'gpu_available',
  'known', // a sidecar error code from a fixed list
  'diagnostic_line', // a fixed line per GPU diagnostic
  'line.len()',
  'load_time_ms',
  'mode',
  'other.kind()', // the variant name, never its fields
  'processing_duration_ms',
  'request.id()',
  'request_kind', // "probe" or "transcription"
  'response.id()',
  'search_dirs.len() * SIDECAR_CANDIDATES.len()',
  'self.is_permanently_refused()', // boolean session refusal latch
  'status',
]);

/** The values interpolated by each log!/format! call outside the test module. */
function interpolated(file: string): string[] {
  const text = file.replace(/\r\n/g, '\n');
  const testStart = text.indexOf('#[cfg(test)]\nmod tests');
  const source = testStart === -1 ? text : text.slice(0, testStart);
  const values: string[] = [];
  for (const match of source.matchAll(/(?:log::(?:info|warn|error|debug|trace)!|format!)\(/g)) {
    const parts: string[] = [];
    let depth = 1, quoted = false, escaped = false, current = '';
    for (let end = match.index + match[0].length; end < source.length && depth; end++) {
      const c = source[end];
      if (quoted) {
        current += c;
        if (escaped) escaped = false; else if (c === '\\') escaped = true; else if (c === '"') quoted = false;
        continue;
      }
      if (c === '"') quoted = true;
      else if ('([{'.includes(c)) depth++;
      else if (')]}'.includes(c) && --depth === 0) break;
      else if (c === ',' && depth === 1) { parts.push(current); current = ''; continue; }
      current += c;
    }
    parts.push(current);
    const [format = '', ...args] = parts.map(part => part.replace(/\s+/g, ' ').trim()).filter(Boolean);
    for (const inline of format.matchAll(/\{([A-Za-z_]\w*)[^}]*\}/g)) values.push(inline[1]);
    values.push(...args);
  }
  return values;
}

function isTestRustFile(path: string): boolean {
  const normalized = path.replace(/\\/g, '/');
  const name = normalized.split('/').pop() ?? '';
  return normalized.includes('/tests/') || name === 'tests.rs' || name === 'test.rs' || name.endsWith('_tests.rs') || name.endsWith('_test.rs');
}

function productionRustFiles(dir: string): string[] {
  if (!existsSync(dir)) return [];
  const files: string[] = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) {
      files.push(...productionRustFiles(path));
    } else if (entry.name.endsWith('.rs') && !isTestRustFile(path)) {
      files.push(path);
    }
  }
  return files.sort();
}

describe('Whisper Vulkan sidecar log privacy', () => {
  it('logs and returns only audited values, never a file path', () => {
    const files = [
      'src-tauri/src/whisper/gpu_sidecar.rs',
      ...productionRustFiles('src-tauri/src/whisper/gpu_sidecar'),
    ];
    expect(files.length).toBeGreaterThan(1);
    const values = files.flatMap(file => interpolated(readFileSync(file, 'utf8')));
    expect(values.length).toBeGreaterThan(10);
    expect(values.filter(value => !AUDITED.has(value))).toEqual([]);
  });

  it('catches a path however it is named', () => {
    const leak = 'fn f(p: &Path) { log::info!("{p:?}"); let dir = x; format!("at {}", dir.display()); }\n#[cfg(test)]\nmod tests {}';
    expect(interpolated(leak).filter(value => !AUDITED.has(value))).toEqual(['p', 'dir.display()']);
  });

  it('rejects the raw sidecar line, which carries stderr or reply text', () => {
    const leak = 'fn f(line: &str) { log::warn!("sidecar said {line}"); format!("{}", line); }\n#[cfg(test)]\nmod tests {}';
    expect(interpolated(leak).filter(value => !AUDITED.has(value))).toEqual(['line', 'line']);
  });

  it('scans the whole file when it has no test module', () => {
    const leak = 'fn f(line: &str) { format!("{}", line); }';
    expect(interpolated(leak).filter(value => !AUDITED.has(value))).toEqual(['line']);
  });
});
