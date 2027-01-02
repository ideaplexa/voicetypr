import type { DictationContext, DictationLanguage } from '@/pill/contracts';
import type { IslandMachine } from '@/pill/island';
import { pillLanguageLabel } from '@/pill/language-label';
import type { QuickOptions } from '@/pill/quick-settings';

interface Live {
  generation: number;
  label: string;
}

const states = new WeakMap<IslandMachine, Live>();

export function liveLanguageContext(machine: IslandMachine, value: DictationContext) {
  const live = states.get(machine);
  if (!live) return;
  if (live.generation !== value.generation || value.language.code !== 'auto') states.delete(machine);
}

export function liveLanguageEvent(machine: IslandMachine, value: DictationLanguage, quick?: QuickOptions) {
  if (!value || typeof value.generation !== 'number' || typeof value.language !== 'string') return false;
  if (value.generation < Math.max(machine.takeGeneration, machine.latestRecordingGeneration)) return false;
  if (value.generation !== machine.takeGeneration && value.generation !== machine.context.generation) return false;
  const label = pillLanguageLabel(value.language);
  machine.context.language = { code: value.language, label };
  states.set(machine, { generation: value.generation, label });
  if (quick) quick.language.current = label;
  return true;
}

export function liveLanguageQuickOptions(machine: IslandMachine, value: QuickOptions) {
  const live = states.get(machine);
  if (live && (live.generation === machine.takeGeneration || live.generation === machine.context.generation)) {
    value.language.current = live.label;
  }
}
