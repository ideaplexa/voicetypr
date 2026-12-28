import type { DictationContext } from '@/pill/contracts';
export const elapsed = (seconds: number) => `${Math.floor(seconds / 60)}:${Math.floor(seconds % 60).toString().padStart(2, '0')}`;
export const styleName = (context: DictationContext) => context.polish.style ? context.polish.style[0].toUpperCase() + context.polish.style.slice(1) : '· not polished';
export const micName = (name: string) => name.replace(/^(?:Headset |Internal )?Microphone(?: Array)?\s*\((.+)\)$/, '$1').replace(/ Microphone$/, '').replace(/^(?:(?:Headset |Internal )?Microphone(?: Array)?)$/, 'Mic');
export const copiedTitle = (mac: boolean) => `Copied — press ${mac ? '⌘V' : 'Ctrl+V'}`;
export const shortcutVerb = (mode: DictationContext['mode']) => mode === 'hybrid' ? 'Tap or hold ' : mode === 'hold' ? 'Hold ' : 'Press ';
export const shortCopy = (context: DictationContext) => `Too short — ${context.mode === 'hold' ? 'hold' : 'talk'} a bit longer`;

/** The dictation queue's rows and cards (MOI-1284). */
export const queueCopy = {
  waiting: 'Waiting', ready: 'Ready', transcribing: 'Transcribing', polishing: 'Polishing', pasted: 'Pasted', need: 'Not pasted',
  words: (words: number) => ` · ${words} words`,
  more: (count: number) => `+${count} more`,
  cancel: 'Cancel this dictation',
  fullTitle: 'Wait for one to finish',
  fullSub: (unfinished: number) => `${unfinished} ${unfinished === 1 ? 'dictation' : 'dictations'} still finishing`,
  heldTitle: (app: string) => `Couldn't paste in ${app || 'the app'}`,
  heldSub: { window_closed: 'Its window was closed', not_in_front: "Its window isn't in front" },
  pasteHere: 'Paste here',
  heldClose: 'Close, text stays in History',
} as const;

export const contextMicName = (context: DictationContext) => micName(/^(?:(?:Headset |Internal )?Microphone(?: Array)?)$/.test(context.mic.name) ? context.mic.tooltip : context.mic.name);
