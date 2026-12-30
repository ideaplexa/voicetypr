import { afterEach, describe, expect, it, vi } from 'vitest';
import { createIsland } from '@/pill/renderer';

describe('Pill hot-path performance contracts', () => {
  afterEach(() => {
    document.body.replaceChildren();
    vi.clearAllTimers();
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  function setupIsland() {
    vi.useFakeTimers();
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(null);
    const host = document.createElement('div');
    document.body.append(host);
    const hitRegions = vi.fn();
    const setTimeoutSpy = vi.spyOn(window, 'setTimeout');
    const island = createIsland(host, {
      mac: true,
      actions: {
        toggle: vi.fn(async () => {}),
        cancel: vi.fn(async () => {}),
        stop: vi.fn(async () => {}),
        dismiss: vi.fn(async () => {}),
        original: vi.fn(async () => 'copied'),
      },
      icon: async () => null,
      hitRegions,
      setTimeout: window.setTimeout.bind(window),
      clearTimeout: window.clearTimeout.bind(window),
    });
    island.settings({ pill_indicator_mode: 'always', transcription_mode: 'live_preview' });
    return { host, island, hitRegions, setTimeoutSpy };
  }

  it('does not trigger full sync or reset pasted timer on repeated pointer moves with unchanged inside', async () => {
    const { host, island, hitRegions, setTimeoutSpy } = setupIsland();
    island.start(1);
    await vi.advanceTimersByTimeAsync(400);

    // First enter updates cancel visibility & schedules action region update
    island.pointer({ inside: true, x: 230, y: 410 });
    expect(host.querySelector<HTMLButtonElement>('.cancel')!.style.opacity).toBe('');
    await vi.advanceTimersByTimeAsync(50);

    const surface = host.querySelector<HTMLElement>('.pill-surface')!;
    const setPropSpy = vi.spyOn(surface.style, 'setProperty');
    hitRegions.mockClear();

    // Repeated moves while staying inside during recording must not re-run sync/layout/paint
    for (let i = 0; i < 10; i++) {
      island.pointer({ inside: true, x: 230 + i, y: 410 });
    }
    expect(setPropSpy).not.toHaveBeenCalled();

    // Transition to pasted -> pointer moves with unchanged inside must not reset pasted timer
    island.work('transcribing', 1);
    island.outcome({ generation: 1, outcome: 'pasted', words: 4, polished: false });
    await vi.advanceTimersByTimeAsync(100);
    setTimeoutSpy.mockClear();
    setPropSpy.mockClear();

    // Still inside: repeated moves do nothing
    for (let i = 0; i < 5; i++) {
      island.pointer({ inside: true, x: 230 + i, y: 410 });
    }
    expect(setTimeoutSpy).not.toHaveBeenCalled();
    expect(setPropSpy).not.toHaveBeenCalled();

    island.destroy();
  });

  it('fast-paths stream() updates while already in live state without full sync or hit-region churn', async () => {
    const { host, island, hitRegions } = setupIsland();
    island.start(1);
    await vi.advanceTimersByTimeAsync(200);

    // First partial transitions listening -> live (runs full sync once)
    island.stream({
      type: 'partial',
      session_id: 1,
      revision: 1,
      committed: 'Hello',
      tentative: ' world',
    });
    await vi.advanceTimersByTimeAsync(1500);
    expect(island.machine.state).toBe('live');

    const content = host.querySelector<HTMLElement>('.pill-content')!;
    const contentWidthSpy = vi.spyOn(content.style, 'width', 'set');
    const rectSpy = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect');
    hitRegions.mockClear();

    // Subsequent partials stay in 'live' -> fast-path updates words without layout/sync/actionRegionsDirty
    island.stream({
      type: 'partial',
      session_id: 1,
      revision: 2,
      committed: 'Hello world',
      tentative: ' today',
    });
    await vi.advanceTimersByTimeAsync(50);

    expect(host.querySelector('.pill-committed')?.textContent).toBe('Hello world');
    expect(host.querySelector('.pill-tentative')?.textContent).toBe(' today');
    expect(contentWidthSpy).not.toHaveBeenCalled();
    expect(rectSpy).not.toHaveBeenCalled();
    expect(hitRegions).not.toHaveBeenCalled();

    island.destroy();
  });
});
