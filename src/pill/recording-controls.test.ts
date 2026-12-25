import { afterEach, expect, it, vi } from 'vitest';
import { createIsland } from '@/pill/renderer';
import { pillHarness } from '@/pill/test-harness';

let h: ReturnType<typeof pillHarness>;
afterEach(() => h?.destroy());
const ready = async (settings: Record<string, unknown> = {}) => {
  h = pillHarness(settings); await h.settle(0);
  h.emit('recording-state-changed', { state: 'starting', generation: 1 });
  expect(h.get('.ctl').hidden).toBe(true);
  h.emit('recording-state-changed', { state: 'recording', generation: 1 });
  await h.settle(1000);
};

it('keeps Stop visible without hover and reserves the same listening width on hover', async () => {
  await ready();
  expect(h.get('.ctl').hidden).toBe(false);
  expect(h.get('.ctl').inert).toBe(false);
  expect(h.get('.stop').style.opacity).not.toBe('0');
  expect(h.get('.cancel').style.opacity).toBe('0');
  const width = h.get('.pill-content').style.width;
  h.emit('pill-pointer', { inside: true });
  await h.settle(350);
  expect(h.get('.cancel').style.opacity).toBe('');
  expect(h.get('.pill-content').style.width).toBe(width);
  h.get<HTMLButtonElement>('.stop').click();
  expect(h.invoke).toHaveBeenCalledWith('stop_recording', { generation: 1 });
  expect(h.invoke).not.toHaveBeenCalledWith('cancel_recording');
  expect(h.get<HTMLButtonElement>('.stop').disabled).toBe(true);
});

it('keeps Cancel separate from Stop without triggering the capsule stop action', async () => {
  await ready();
  h.emit('pill-pointer', { inside: true });
  h.get<HTMLButtonElement>('.cancel').click();
  expect(h.invoke).toHaveBeenCalledWith('cancel_recording');
  expect(h.invoke.mock.calls.filter(([cmd]) => cmd === 'stop_recording')).toHaveLength(0);
});

it('preserves the existing next-capsule-click stop action during recording', async () => {
  await ready();
  h.get('.pill-surface').click();
  expect(h.invoke).toHaveBeenCalledWith('stop_recording', { generation: 1 });
  expect(h.invoke).not.toHaveBeenCalledWith('cancel_recording');
});

it.each(['.stop', '.listening-row'])('does not retarget a press on %s across a new take', async selector => {
  await ready();
  const target = h.get(selector);
  target.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true }));
  h.emit('recording-state-changed', { state: 'recording', generation: 2 });
  target.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }));
  target.click();
  expect(h.invoke.mock.calls.filter(([cmd]) => cmd === 'stop_recording')).toHaveLength(0);
  expect(h.get<HTMLButtonElement>('.stop').disabled).toBe(false);
  target.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true }));
  target.click();
  expect(h.invoke).toHaveBeenCalledWith('stop_recording', { generation: 2 });
});

it('does not turn a released Stop into a new toggle after the take ends', async () => {
  await ready();
  const surface = h.get('.pill-surface');
  surface.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }));
  h.emit('recording-state-changed', { state: 'idle', generation: 1 });
  await h.settle();
  surface.click();
  expect(h.invoke.mock.calls.filter(([cmd]) => cmd === 'toggle_recording')).toHaveLength(0);
});

it('keeps the original mouse press across an interrupted touch on a newer take', async () => {
  await ready();
  const stop = h.get('.stop');
  const mouse = { bubbles: true, pointerType: 'mouse', pointerId: 1 };
  const touch = { bubbles: true, pointerType: 'touch', pointerId: 2 };
  stop.dispatchEvent(new PointerEvent('pointerdown', mouse));
  h.emit('recording-state-changed', { state: 'recording', generation: 2 });
  stop.dispatchEvent(new PointerEvent('pointerdown', touch));
  stop.dispatchEvent(new PointerEvent('pointercancel', touch));
  stop.dispatchEvent(new PointerEvent('click', mouse));
  expect(h.invoke.mock.calls.filter(([cmd]) => cmd === 'stop_recording')).toHaveLength(0);
});

it('suppresses repeated keyboard activation without blocking a fresh Enter', async () => {
  await ready();
  const stop = h.get('.stop');
  const enter = (repeat: boolean) => {
    if (stop.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', repeat, cancelable: true }))) stop.click();
  };
  enter(false);
  h.emit('recording-state-changed', { state: 'recording', generation: 2 });
  enter(true);
  expect(h.invoke.mock.calls.filter(([cmd]) => cmd === 'stop_recording')).toHaveLength(1);
  enter(false);
  expect(h.invoke).toHaveBeenCalledWith('stop_recording', { generation: 2 });
});

it('hydrates a cold untagged cue without arming a press made before the snapshot', async () => {
  h = pillHarness();
  let hydrate!: () => void;
  h.invoke.mockImplementation(async cmd => cmd === 'get_current_recording_state'
    ? new Promise(resolve => { hydrate = () => resolve({ state: 'recording', generation: 8 }); }) : null);
  await h.settle(0);
  h.emit('recording-started');
  const stop = h.get('.stop');
  stop.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }));
  hydrate(); await h.settle(0);
  stop.click();
  expect(h.invoke.mock.calls.filter(([cmd]) => cmd === 'stop_recording')).toHaveLength(0);
  stop.click();
  expect(h.invoke).toHaveBeenCalledWith('stop_recording', { generation: 8 });
});

it('does not use context as a missing take ID, but accepts a later tagged state', async () => {
  h = pillHarness(); await h.settle(0);
  h.context({ generation: 7 });
  h.emit('recording-started');
  h.get('.stop').click();
  expect(h.invoke.mock.calls.filter(([cmd]) => cmd === 'stop_recording')).toHaveLength(0);
  h.emit('recording-state-changed', { state: 'recording', generation: 7 });
  h.get('.stop').click();
  expect(h.invoke).toHaveBeenCalledWith('stop_recording', { generation: 7 });
});

it('binds a Starting capsule stop to its published generation, before context arrives', async () => {
  h = pillHarness(); await h.settle(0);
  h.emit('recording-state-changed', { state: 'starting', generation: 9 });
  h.get('.pill-surface').click();
  expect(h.invoke).toHaveBeenCalledWith('stop_recording', { generation: 9 });
});

it('keeps a rejected delayed IPC for A from unlocking a stop in flight for B', async () => {
  await ready();
  let reject!: () => void;
  const delayed = new Promise<never>((_, fail) => { reject = () => fail(new Error('late failure')); });
  h.invoke.mockImplementation(cmd => cmd === 'stop_recording' ? delayed : Promise.resolve(null));
  h.get('.stop').click();
  expect(h.invoke).toHaveBeenCalledWith('stop_recording', { generation: 1 });
  h.invoke.mockImplementation(async () => null);
  h.emit('recording-state-changed', { state: 'recording', generation: 2 });
  h.get('.stop').click();
  reject(); await h.settle(0);
  h.get('.pill-surface').click();
  expect(h.invoke.mock.calls.filter(([cmd]) => cmd === 'stop_recording')).toEqual([
    ['stop_recording', { generation: 1 }], ['stop_recording', { generation: 2 }],
  ]);
});

it('prevents mouse focus on Stop while retaining its keyboard button semantics', async () => {
  await ready();
  const stop = h.get<HTMLButtonElement>('.stop');
  const down = new MouseEvent('mousedown', { bubbles: true, cancelable: true });
  stop.dispatchEvent(down);
  expect(down.defaultPrevented).toBe(true);
  expect(stop.type).toBe('button');
  expect(stop.getAttribute('aria-label')).toBe('Stop recording');
});

it('keeps Stop available in start details and live preview as well as listening', async () => {
  await ready({ transcription_mode: 'live_preview' });
  h.context({ generation: 1, show_start_card: true });
  expect(h.get('.pill-root').dataset.state).toBe('start');
  expect(h.get('.ctl').hidden).toBe(false);
  h.emit('transcription-stream', { type: 'partial', session_id: 1, revision: 1, committed: 'Words', tentative: '' });
  await h.settle(800);
  expect(h.get('.pill-root').dataset.state).toBe('live');
  expect(h.get('.ctl').hidden).toBe(false);
  h.emit('transcription-started');
  expect(h.get('.ctl').hidden).toBe(true);
});

it.each(['copied', 'no_permission'] as const)('clicking dismiss on a sticky %s capsule does not start a new recording', async outcome => {
  h = pillHarness(); await h.settle(0);
  h.context({ generation: 1 });
  h.emit('recording-state-changed', { state: 'starting', generation: 1 });
  h.emit('recording-state-changed', { state: 'recording', generation: 1 });
  h.emit('recording-state-changed', { state: 'transcribing', generation: 1 });
  h.emit('paste-outcome', { generation: 1, outcome, words: 2, polished: false });
  h.emit('pill-pointer', { inside: true });
  await h.settle(150);
  h.get<HTMLButtonElement>('.dismiss').click();
  await h.settle(50);
  expect(h.invoke.mock.calls.filter(([cmd]) => cmd === 'toggle_recording')).toHaveLength(0);
  expect(h.get('.pill-root').dataset.state).toBe('idle');
});

it('clicking note dismiss on a no-speech capsule does not start a new recording', async () => {
  vi.useFakeTimers();
  const host = document.createElement('div'); document.body.appendChild(host);
  const toggle = vi.fn(async () => {});
  const island = createIsland(host, {
    mac: true,
    actions: { toggle, cancel: vi.fn(async () => {}), stop: vi.fn(async () => {}), dismiss: vi.fn(async () => {}) },
    icon: async () => null,
    hitRegions: vi.fn(),
    setTimeout: window.setTimeout.bind(window),
    clearTimeout: window.clearTimeout.bind(window),
  });
  island.flash('nospeech');
  island.pointer({ inside: true });
  await vi.advanceTimersByTimeAsync(150);
  host.querySelector<HTMLButtonElement>('.note-dismiss')!.click();
  await vi.advanceTimersByTimeAsync(50);
  expect(toggle).not.toHaveBeenCalled();
  expect(island.machine.state).toBe('rest');
  island.destroy(); host.remove();
  vi.clearAllTimers(); vi.useRealTimers();
});
