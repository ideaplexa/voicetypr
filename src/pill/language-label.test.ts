import { afterEach, describe, expect, it, vi } from 'vitest';
import { createRecordingPill } from '@/pill';
import { emptyContext } from '@/pill/contracts';
import { quickFixture } from '@/ui-preview/pill-quick';
import type { QuickOptions } from '@/pill/quick-settings';

let cleanup: (() => void) | undefined;
afterEach(() => { cleanup?.(); cleanup = undefined; vi.useRealTimers(); vi.restoreAllMocks(); });

function quickWithLanguage(current: string, autoChecked: boolean): QuickOptions {
  const quick = quickFixture();
  quick.language = {
    current,
    options: [
      { id: 'language_auto', label: 'Auto', checked: autoChecked },
      { id: 'language_en', label: 'English', checked: current === 'English' },
      { id: 'language_bn', label: 'Bangla', checked: current === 'Bangla' },
    ],
  };
  return quick;
}

function harness(initialQuick: QuickOptions) {
  vi.useFakeTimers();
  vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(null);
  const root = document.createElement('div'); document.body.append(root);
  const handlers = new Map<string, (event: { payload: unknown }) => void>();
  let quick = initialQuick;
  const invoke = vi.fn(async (cmd: string): Promise<unknown> => {
    if (cmd === 'get_settings') return { pill_indicator_mode: 'always', streaming_preview_enabled: true };
    if (cmd === 'get_current_recording_state') return { state: 'idle', error: null };
    if (cmd === 'island_quick_options') return quick;
    return null;
  });
  const controller = createRecordingPill(root, {
    invoke: invoke as never,
    listen: async (name, handler) => {
      handlers.set(name, handler as never);
      return () => { handlers.delete(name); };
    },
  });
  const emit = (name: string, payload?: unknown) => handlers.get(name)?.({ payload });
  const settle = async (ms = 0) => { await vi.advanceTimersByTimeAsync(ms); };
  const context = (generation: number) => {
    emit('dictation-context', { ...emptyContext(), generation, language: { code: 'auto', label: 'Auto' } });
  };
  const get = <T extends HTMLElement = HTMLElement>(selector: string) => root.querySelector<T>(selector)!;
  cleanup = () => { controller.destroy(); root.remove(); vi.clearAllTimers(); };
  return {
    root, invoke, emit, settle, context, get,
    setQuick: (next: QuickOptions) => { quick = next; },
    label: () => get('.peek-language .quick-label').textContent,
  };
}

describe('pill live language label', () => {
  it('shows Auto before lock, updates to each detected language, and resets to Auto on Take 2', async () => {
    const h = harness(quickWithLanguage('Auto', true));
    await h.settle(0);
    h.context(1);
    expect(h.label()).toBe('Auto');
    h.emit('dictation-language', { generation: 1, language: 'bn' });
    expect(h.label()).toBe('Bangla');
    // The next take starts from Automatic again, not the last take's detected label.
    h.context(2);
    expect(h.label()).toBe('Auto');
    h.emit('dictation-language', { generation: 2, language: 'en' });
    expect(h.label()).toBe('English');
    // An older take's notice never overwrites the current label.
    h.emit('dictation-language', { generation: 1, language: 'bn' });
    expect(h.label()).toBe('English');
  });

  it('keeps a concrete language picked after an auto-detected take', async () => {
    const h = harness(quickWithLanguage('Auto', true));
    await h.settle(0);
    h.context(1);
    h.emit('dictation-language', { generation: 1, language: 'bn' });
    expect(h.label()).toBe('Bangla');
    // The user picks English from the pill's language menu; settings refresh the options.
    h.setQuick(quickWithLanguage('English', false));
    h.emit('settings-changed', null);
    await h.settle(0);
    expect(h.label()).toBe('English');
  });

  it('keeps an early language notice when its context arrives afterwards', async () => {
    const h = harness(quickWithLanguage('Auto', true));
    await h.settle(0);
    h.context(1);
    h.emit('recording-state-changed', { state: 'recording', generation: 2 });
    h.emit('dictation-language', { generation: 2, language: 'bn' });
    expect(h.label()).toBe('Bangla');
    h.context(2);
    expect(h.label()).toBe('Bangla');
  });
});
