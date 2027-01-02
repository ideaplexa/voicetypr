import type { DictationContext, DictationLanguage } from '@/pill/contracts';
import type { IslandMachine } from '@/pill/island';
import { pillLanguageLabel } from '@/pill/language-label';
import type { QuickOptions } from '@/pill/quick-settings';

interface Live {
  generation: number;
  code: string;
  label: string;
}

const states = new WeakMap<IslandMachine, Live>();

export function liveLanguageContext(machine: IslandMachine, value: DictationContext) {
  const live = states.get(machine);
  if (!live) return;
  if (value.language.code !== 'auto' || live.generation !== value.generation) {
    states.delete(machine);
    return;
  }
  // An early language notice can arrive before its async context; keep it.
  machine.context.language = { code: live.code, label: live.label };
}

export function liveLanguageClear(machine: IslandMachine) {
  states.delete(machine);
}

export function liveLanguageLabel(machine: IslandMachine) {
  const live = states.get(machine);
  if (!live) return undefined;
  if (live.generation !== machine.takeGeneration && live.generation !== machine.context.generation) return undefined;
  return live.label;
}

export function liveLanguageEvent(machine: IslandMachine, value: DictationLanguage) {
  if (!value || typeof value.generation !== 'number' || typeof value.language !== 'string') return false;
  if (value.generation < Math.max(machine.takeGeneration, machine.latestRecordingGeneration)) return false;
  if (value.generation !== machine.takeGeneration && value.generation !== machine.context.generation) return false;
  const label = pillLanguageLabel(value.language);
  machine.context.language = { code: value.language, label };
  states.set(machine, { generation: value.generation, code: value.language, label });
  return true;
}

export function liveLanguageQuickOptions(machine: IslandMachine, value: QuickOptions) {
  const live = states.get(machine);
  if (!live) return;
  const auto = value.language.options.find((option) => option.id === 'language_auto');
  if (auto?.checked !== true || !machine.recording) {
    states.delete(machine);
    return;
  }
  if (live.generation !== machine.takeGeneration && live.generation !== machine.context.generation) states.delete(machine);
}
