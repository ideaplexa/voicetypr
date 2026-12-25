import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';

const sourceRoot = process.env.O1_REVIEW_SOURCE_ROOT ?? 'src-tauri/src';
const rust = (file: string) => readFileSync(`${sourceRoot}/${file}.rs`, 'utf8');
const collectRustFiles = (dir: string): string[] =>
  readdirSync(`${sourceRoot}/${dir}`, { withFileTypes: true }).flatMap(entry => {
    if (entry.isDirectory()) return collectRustFiles(join(dir, entry.name));
    return entry.name.endsWith('.rs')
      ? [join(dir, entry.name).replace(/\.rs$/, '').replace(/\\/g, '/')]
      : [];
  });
const observabilitySource = () => [
  'observability',
  'observability/trace',
  ...collectRustFiles('observability')
    .filter(file => file !== 'observability/trace')
    .sort(),
].map(rust).join('\n');
// Source integration gates supplement Rust runtime tests, which run outside this sandbox.
const section = (source: string, start: string, end: string) =>
  source.slice(source.indexOf(start), source.indexOf(end, source.indexOf(start)));
function loggingCalls(source: string): string[] {
  const calls: string[] = [];
  for (const match of source.matchAll(/log::(?:warn|error|debug|info|trace)!\(/g)) {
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
  return calls;
}
describe('O1 review integration contracts', () => {
  it('removes only pinned SDK enrichment before schema validation', () => {
    const source = rust('product_analytics');
    const scrubber = section(source, 'fn scrub_event(', 'fn validated_dynamic_properties(');
    expect(scrubber.indexOf('event.remove_prop(key)')).toBeGreaterThan(0);
    expect(scrubber.indexOf('event.remove_prop(key)')).toBeLessThan(scrubber.indexOf('validated_dynamic_properties'));
    expect(source).toContain('"$lib_version__patch"');
    expect(scrubber).not.toMatch(/starts_with\([^)]*\$/);
  });
  it('serializes generic migration and persistence with the dedicated consent lock', () => {
    const source = rust('commands/settings');
    const transaction = section(source, 'pub(crate) async fn persist_generic_settings', 'pub(crate) fn stage_generic_migrations');
    expect(transaction).toContain('CONSENT_MUTATION_LOCK');
    expect(transaction.indexOf('CONSENT_MUTATION_LOCK')).toBeLessThan(transaction.indexOf('migrated_consent'));
    expect(transaction).toContain('store.save()');
    const save = rust('commands/settings_save');
    expect(save).toContain('CONSENT_MUTATION_LOCK');
    expect(save.indexOf('CONSENT_MUTATION_LOCK')).toBeLessThan(save.indexOf('generic_migration_changes(store)'));
    expect(save.indexOf('generic_migration_changes(store)')).toBeLessThan(save.indexOf('drop(consent_guard)'));
    expect(rust('commands/telemetry')).toContain('CONSENT_MUTATION_LOCK.lock().await');
  });
  it('revokes the epoch before synchronously draining the SDK queue', () => {
    const source = rust('product_analytics');
    expect(source).toContain('revoke_with_flush(posthog_rs::flush)');
    const revoke = section(source, 'fn revoke_with_flush(', 'pub(crate) fn consent_epoch(');
    expect(revoke.indexOf('state.generation =')).toBeGreaterThan(0);
    expect(revoke.indexOf('state.generation =')).toBeLessThan(revoke.indexOf('flush()'));
    expect(revoke.indexOf('drop(state)')).toBeLessThan(revoke.indexOf('flush()'));
    expect(source).toContain('.max_capture_attempts(1)');
  });
  it('keeps HTTP and websocket response bodies out of provider logging', () => {
    const cloudSttRoot = sourceRoot.replace(/(?:^|[\\/])src$/, m =>
      m.startsWith('/') || m.startsWith('\\')
        ? `${m[0]}crates/voicetypr-cloud-stt/src`
        : 'crates/voicetypr-cloud-stt/src',
    );
    const collectFrom = (root: string, dir: string): string[] =>
      readdirSync(dir ? `${root}/${dir}` : root, { withFileTypes: true }).flatMap(entry => {
        const rel = dir ? join(dir, entry.name) : entry.name;
        if (entry.isDirectory()) {
          return entry.name === 'tests' ? [] : collectFrom(root, rel);
        }
        return entry.name.endsWith('.rs') ? [`${root}/${rel}`] : [];
      });
    const commonPaths = [
      `${cloudSttRoot}/common.rs`,
      ...collectFrom(cloudSttRoot, 'common').filter(file => !/(?:^|[\\/])(?:tests|.*_tests)\.rs$/.test(file)),
    ];
    const common = commonPaths.map(file => readFileSync(file, 'utf8')).join('\n');
    expect(commonPaths.length).toBeGreaterThan(1);
    expect(common).not.toContain('response body: {snippet}');
    expect(common).toContain('http_failure_log(label, status.as_u16(), &err)');
    const files = [
      ...collectFrom(sourceRoot, 'cloud_stt'),
      ...collectFrom(cloudSttRoot, ''),
      ...collectFrom(sourceRoot, 'ai'),
    ];
    const leaks = files.flatMap(file => loggingCalls(readFileSync(file, 'utf8')).filter(call =>
      /\b(?:body|snippet|response_text|error_body)\b/.test(call.replace(/"(?:[^"\\]|\\.)*"/g, '""'))
      || /\{(?:body|snippet|response_text|error_body)\}/.test(call)));
    expect(leaks).toEqual([]);
    for (const file of [`${cloudSttRoot}/soniox_ws.rs`, `${cloudSttRoot}/deepgram_ws.rs`]) {
      expect(loggingCalls(readFileSync(file, 'utf8')).filter(call => /(?:connect failed|read error).*\{error\}/.test(call))).toEqual([]);
    }
  });
  it('pins outstanding aliases and resolves from the saved kept trace', () => {
    const source = observabilitySource();
    const keptRetry = rust('recording/kept_retry');
    const resolveClip = keptRetry.slice(keptRetry.indexOf('fn resolve_clip('));
    expect(source).toContain('outstanding: HashMap');
    expect(section(source, 'fn inherit_trace(', 'pub const BLOCKED')).not.toContain('t.id != trace.id');
    expect(resolveClip).toContain('clip.trace.as_ref()');
    expect(keptRetry).toContain('_retry_trace_lease = crate::observability::pin(generation)');
  });
  it('threads captured generations through stages and the Polish pipeline', () => {
    const audio = [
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
      .map(file => rust(`commands/${file}`)).join('\n');
    const guards = section(rust('commands/audio_lifecycle'), 'struct DecodeJourneyGuard', '#[cfg(test)]');
    expect(guards).not.toMatch(/product_analytics::capture\(/);
    expect(guards.match(/self\.generation/g)).toHaveLength(2);
    expect(audio).toContain('DeliveryJourneyGuard::new(task_generation)');
    expect(audio).not.toMatch(/product_analytics::capture\(/);
    expect(audio).not.toContain('island_notice::notice(');
    expect(rust('outcome/wire')).toContain('Some(generation)');
    expect(audio.match(/writing::process_(?:upload_)?transcription_at\(/g)).toHaveLength(2);
    const polish = section(rust('commands/ai'), 'pub async fn polish_text_typed(', '#[cfg(test)]');
    expect(polish).not.toContain('current_recording_generation');
    expect(polish).toContain('generation: u64');
    expect(rust('writing/pipeline/polish')).toContain('request.generation,');
  });
  it('claims one retry terminal and distinguishes cancellation from failure', () => {
    const source = rust('recording/kept_retry');
    const retry = section(source, 'async fn retry<', 'fn retry_setup');
    const resolveClip = source.slice(source.indexOf('fn resolve_clip('));
    expect(retry).toContain('Err(RetryError::Cancelled)');
    expect(retry).toContain('if claim_terminal(&lease.terminal)');
    expect(retry).toContain('if resolution == "retried_failed"');
    expect(resolveClip).toContain('claim_terminal(&clip.terminal)');
  });
  it('stamps peek counts and checks their epoch at capture', () => {
    const source = observabilitySource();
    const peeks = section(source, 'struct PeekCounter', '#[cfg(test)]');
    expect(peeks).toContain('current != Some(accepted)');
    expect(peeks).toContain('self.epoch != current');
    expect(peeks).toContain('capture_at_epoch');
    expect(peeks).toContain('Some(epoch)');
  });
  it('writes sanitized panic location and time without PanicHookInfo debug data', () => {
    const source = rust('app_setup');
    const hook = section(source, '// Try to save panic info', '// Forward to the prior');
    expect(hook).not.toContain('Full info');
    expect(hook).not.toMatch(/format![\s\S]*panic_info/);
    expect(hook).toContain('local_panic_record');
  });
});
