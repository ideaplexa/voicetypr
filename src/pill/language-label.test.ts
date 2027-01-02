import { afterEach, describe, expect, it } from 'vitest';
import { pillHarness } from '@/pill/test-harness';

let cleanup: (() => void) | undefined;
afterEach(() => { cleanup?.(); cleanup = undefined; });

describe('pill live language label', () => {
  it('shows Auto before lock and quietly updates to each detected language', async () => {
    const h = pillHarness();
    cleanup = () => h.destroy();
    await h.settle(0);
    h.context({ language: { code: 'auto', label: 'Auto' } });
    expect(h.get('.peek-language .quick-label').textContent).toBe('Auto');
    const stateBefore = h.get('.pill-root').dataset.state;
    h.emit('dictation-language', { generation: 1, language: 'bn' });
    expect(h.get('.peek-language .quick-label').textContent).toBe('Bangla');
    expect(h.get('.pill-root').dataset.state).toBe(stateBefore);
    h.emit('dictation-language', { generation: 1, language: 'en' });
    expect(h.get('.peek-language .quick-label').textContent).toBe('English');
    // An older take's notice never overwrites the current label.
    h.emit('dictation-language', { generation: 0, language: 'hi' });
    expect(h.get('.peek-language .quick-label').textContent).toBe('English');
  });
});
