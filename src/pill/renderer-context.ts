import { formatKeyForDisplay } from '@/lib/keyboard-normalizer';
import type { DictationContext } from '@/pill/contracts';
import { contextMicName, shortcutVerb, styleName } from '@/pill/copy';
import type { createIslandDom } from '@/pill/dom';
import { icon } from '@/pill/icons';
import type { Layers } from '@/pill/layers';
import type { QuickOptions } from '@/pill/quick-settings';

export type IslandDom = ReturnType<typeof createIslandDom>;

export function setPillText(dom: IslandDom, selector: string, value: string) {
  const el = dom.get<HTMLElement>(selector);
  if (el.textContent !== value) el.textContent = value;
  if (el.matches('.done-label,.note-text')) el.title = value;
}

export function measureInlineWidth(dom: IslandDom, selector: string) {
  const range = document.createRange();
  range.selectNodeContents(dom.get(selector));
  const width =
    typeof range.getBoundingClientRect === 'function' ? range.getBoundingClientRect().width : 0;
  range.detach();
  return width;
}

export function formatWordCount(words: number) {
  return `${words} ${words === 1 ? 'word' : 'words'}`;
}

export function renderContextText(params: {
  dom: IslandDom;
  layers: Layers;
  context: DictationContext;
  quick: QuickOptions | undefined;
  pickOpen: boolean;
  shortcut: string;
  mac: boolean;
  liveLanguage?: string;
}) {
  const { dom, layers, context: c, quick, pickOpen, shortcut, mac, liveLanguage } = params;
  const polishLabel = c.polish.style ? styleName(c) : 'Polish off';
  layers.swapText(dom.get('.style-name'), polishLabel);
  setPillText(dom, '.mic-name', contextMicName(c));
  dom.get<HTMLElement>('.style-icon').hidden = dom.get<HTMLElement>('.style-chevron').hidden =
    !c.polish.style;
  dom.get<HTMLElement>('.mic-dot').classList.toggle('bad', !c.mic.ok);
  setPillText(
    dom,
    '.engine-chip',
    c.kind === 'command'
      ? c.commandTarget === 'selection'
        ? 'Command · Edit selection'
        : 'Command · Generate'
      : c.engine.short_name,
  );
  dom.get<HTMLElement>('.style-chip').hidden = c.kind === 'command';
  dom.get<HTMLElement>('.mic-chip').title = c.mic.tooltip;
  dom.get<HTMLElement>('.style-chip').classList.toggle('raw', !c.polish.style);
  if (pickOpen) return; // Defer chip ink until its panel returns, then cross-fade it.
  const language = liveLanguage ?? (quick ? quick.language.current : c.language.label);
  const labels = quick
    ? [quick.polish.current, quick.engine.current, quick.mic_ok ? quick.mic.current : 'No mic', language]
    : [polishLabel, c.engine.short_name, c.mic.ok ? contextMicName(c) : 'No mic', language];
  for (const [index, selector] of [
    '.peek-style',
    '.peek-engine',
    '.peek-mic',
    '.peek-language',
  ].entries()) {
    layers.swapText(dom.get(`${selector} .quick-label`), labels[index]);
  }
  const micOk = quick?.mic_ok ?? c.mic.ok;
  dom.get<HTMLElement>('.peek-mic').classList.toggle('bad', !micOk);
  const hint = dom.get<HTMLElement>('.peek-hint');
  hint.replaceChildren();
  if (!micOk) {
    hint.textContent = 'No mic — pick one below';
  } else {
    hint.append(shortcutVerb(quick?.shortcut_caps.mode ?? c.mode));
    for (const key of quick?.shortcut_caps.keys ?? shortcut.split('+')) {
      const cap = document.createElement('kbd');
      cap.className = 'kc';
      cap.textContent = key === 'Space' ? 'Space' : formatKeyForDisplay(key, mac);
      hint.append(cap);
    }
    hint.append(' to talk');
  }
  const record = dom.get<HTMLButtonElement>('.record');
  record.classList.toggle('bad', !micOk);
  record.innerHTML = icon(micOk ? 'mic' : 'mic-off', 16);
}
