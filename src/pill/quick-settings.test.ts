import { afterEach, describe, expect, it, vi } from 'vitest';
import { fireEvent } from '@testing-library/react';
import { createIsland } from '@/pill/renderer';
import { quickFixture } from '@/ui-preview/pill-quick';
import { PickGuard, pickPlacement, quickRows, dotCentre } from '@/pill/quick-settings';
import { pillHarness } from '@/pill/test-harness';
import type { PillIndicatorPosition } from '@/types';
import type { Rect } from '@/pill/shape';

let cleanup: (() => void) | undefined;
afterEach(() => { cleanup?.(); cleanup = undefined; vi.useRealTimers(); vi.restoreAllMocks(); });
function renderer(mac = true) {
  vi.useFakeTimers(); vi.spyOn(HTMLCanvasElement.prototype,'getContext').mockReturnValue(null);
  const host=document.createElement('div'); document.body.append(host);
  const start=vi.fn(async()=>true), quickSet=vi.fn(async()=>{}), regions=vi.fn<(rects: Rect[], actionRects: Rect[]) => void>();
  const island=createIsland(host,{mac, actions:{toggle:start,quickSet,stop:async()=>{},cancel:async()=>{},dismiss:async()=>{}},icon:async()=>null,hitRegions:regions,setTimeout:window.setTimeout.bind(window),clearTimeout:window.clearTimeout.bind(window)});
  island.settings({pill_indicator_mode:'always'}); island.quickOptions(quickFixture(!mac));
  const get=<T extends HTMLElement=HTMLElement>(selector:string)=>host.querySelector<T>(selector)!;
  const settle=async(ms=800)=>{await vi.advanceTimersByTimeAsync(ms);};
  const peek=async()=>{island.pointer({inside:true});await settle(900);};
  cleanup=()=>{island.destroy();host.remove();vi.clearAllTimers();};
  return {island,host,start,quickSet,regions,get,settle,peek};
}
describe('P5 quick settings',()=>{
  it('dwells 450ms, guards early clicks, then permits a quick dot click',async()=>{
    const h=renderer();h.island.pointer({inside:true});fireEvent.click(h.get('.pill-rest-dot'));expect(h.start).not.toHaveBeenCalled();
    await h.settle(120);fireEvent.click(h.get('.pill-rest-dot'));expect(h.start).toHaveBeenCalledOnce();
    expect(h.island.machine.state).toBe('rest'); // no optimistic generation/start
    await h.settle(329);expect(h.island.machine.state).toBe('rest');await h.settle(1);expect(h.island.machine.state).toBe('peek');
  });
  it('fast motion resets slow dwell and stationary native events can open',async()=>{
    // The rest dot is anchored bottom-centre at (231, 425), so it spans x 225..237, y 413..425.
    const h=renderer();
    h.island.pointer({inside:true,x:226,y:414});await h.settle(300);
    h.island.pointer({inside:true,x:236,y:414});await h.settle(10);
    h.island.pointer({inside:true,x:226,y:414});await h.settle(449);expect(h.island.machine.state).toBe('rest');await h.settle(1);expect(h.island.machine.state).toBe('peek');
  });
  it('closes exactly 400ms after leaving and cancels close on reentry',async()=>{
    const h=renderer();await h.peek();h.island.pointer({inside:false});await h.settle(399);expect(h.island.machine.state).toBe('peek');
    h.island.pointer({inside:true});await h.settle(50);expect(h.island.machine.state).toBe('peek');h.island.pointer({inside:false});await h.settle(400);expect(h.island.machine.state).toBe('rest');
  });
  it('empty peek and record click use the same real start action',async()=>{
    const h=renderer();await h.peek();fireEvent.click(h.get('.record'));await h.settle(300);fireEvent.click(h.get('.peek-row'));expect(h.start).toHaveBeenCalledTimes(2);
  });
  it.each(['polish','engine','mic','language'] as const)('picks %s through shared IPC after the 250ms guard',async kind=>{
    const h=renderer();await h.peek();fireEvent.click(h.get(kind==='polish'?'.peek-style':`.peek-${kind}`));
    const row=h.get<HTMLButtonElement>('.pick-option:not(:disabled)');fireEvent.click(row);await h.settle(249);fireEvent.click(row);expect(h.quickSet).not.toHaveBeenCalled();
    await h.settle(1);fireEvent.click(row);await h.settle(0);expect(h.quickSet).toHaveBeenCalledWith(kind,row.dataset.id);
    expect(h.get(`[data-id="${row.dataset.id}"]`).getAttribute('aria-selected')).toBe('true');h.island.pointer({inside:true});await h.settle(350);expect(h.get('.pill-root').dataset.state).toBe('peek');
    if(kind==='polish') { expect(h.get('.peek-style .quick-label').textContent).toBe('Off'); expect(h.get('.peek-style .label-ghost').textContent).toBe('Message'); }
  });
  it('moving 4px unlocks a pick early',async()=>{
    const h=renderer();await h.peek();fireEvent.click(h.get('.peek-style'));h.island.pointer({inside:true,x:4,y:0});fireEvent.click(h.get('.pick-option'));await h.settle(0);expect(h.quickSet).toHaveBeenCalledOnce();
  });
  it('errors retain the selection, reenable rows and show content-free copy',async()=>{
    const h=renderer();h.quickSet.mockRejectedValueOnce(new Error('secret'));await h.peek();fireEvent.click(h.get('.peek-style'));await h.settle(250);fireEvent.click(h.get('.pick-option'));await h.settle(0);
    expect(h.get('.pick-error').hidden).toBe(false);expect(h.get('.pick-error').textContent).not.toContain('secret');expect(h.get<HTMLButtonElement>('.pick-option').disabled).toBe(false);
  });
  it('refreshes settled action regions when picker rows change or scroll',async()=>{
    const h=renderer();await h.peek();fireEvent.click(h.get('.peek-style'));await h.settle(1000);
    const surface=h.regions.mock.lastCall![0][0];
    let y=surface.y+50;
    const original=HTMLElement.prototype.getBoundingClientRect;
    vi.spyOn(HTMLElement.prototype,'getBoundingClientRect').mockImplementation(function(this:HTMLElement){
      if(this.matches('.pick-option[data-id="style_Off"]'))return new DOMRect(surface.x+15,y,100,20);
      if(this.matches('.pick-list,.pill-surface'))return new DOMRect(surface.x,surface.y,surface.width,surface.height);
      return original.call(this);
    });
    h.island.quickOptions(quickFixture());await h.settle(500);
    const rect=()=>({x:surface.x+15,y,width:100,height:20});
    expect(h.regions.mock.lastCall![1]).toEqual([rect()]);
    let reject=(_error:Error)=>{};
    h.quickSet.mockImplementationOnce(()=>new Promise<void>((_resolve,fail)=>{reject=fail;}));
    fireEvent.click(h.get('.pick-option[data-id="style_Off"]'));await h.settle(100);
    expect(h.regions.mock.lastCall![1]).toEqual([]);
    reject(new Error('Unavailable'));await h.settle(100);
    expect(h.regions.mock.lastCall![1]).toEqual([rect()]);
    y+=10;fireEvent.scroll(h.get('.pick-list'));await h.settle(100);
    expect(h.regions.mock.lastCall![1]).toEqual([rect()]);
  });
  it('shows disabled engine group headers and back returns to peek',async()=>{
    const h=renderer(false);await h.peek();fireEvent.click(h.get('.peek-engine'));expect([...h.host.querySelectorAll<HTMLButtonElement>('.pick-option:disabled')].map(el=>el.textContent)).toEqual(['On this PC✓','Cloud✓','Network✓']);
    fireEvent.click(h.get('.pick-back'));expect(h.get('.pill-root').dataset.state).toBe('peek');
  });
  it('default style pick refreshes the effective app style instead of changing the take',async()=>{
    const h=renderer();
    const options=quickFixture();options.polish.current='Notes';
    const effective={generation:1,app_name:'Editor',style:'writing',will_run:true,overridden:true};
    h.island.context({...h.island.machine.context,generation:1,app:{name:'Editor',icon_key:null},show_start_card:true,polish:{will_run:true,style:'writing',key_ok:true,keep_words:false}});
    h.island.quickOptions({...options,polish_context:effective});h.island.start();await h.settle(300);
    fireEvent.click(h.get('.style-chip'));
    expect(h.get('.pick-title').textContent).toBe('Default style');
    const hint=h.host.querySelector<HTMLButtonElement>('[data-id="header:app-style"]')!;
    expect(hint.disabled).toBe(true);expect(hint.textContent).toBe('Editor uses Writing✓');
    h.quickSet.mockImplementationOnce(async()=>{h.island.quickOptions({...options,polish_context:effective});});
    await h.settle(250);fireEvent.click(h.get('[data-id="style_Notes"]'));await h.settle(0);
    expect(h.quickSet).toHaveBeenCalledWith('polish','style_Notes');
    expect(h.island.machine.context.polish.style).toBe('writing');
    await h.settle(1000);expect(h.get('.style-name').textContent).toBe('Writing');
  });
  it.each(['toggle','push_to_talk'])('the next island click stops a pointer take in %s mode',async recording_mode=>{
    const h=pillHarness({recording_mode});cleanup=()=>h.destroy();await h.settle(0);
    h.emit('pill-pointer',{inside:true});await h.settle(120);fireEvent.click(h.get('.pill-rest-dot'));await h.settle(0);
    h.emit('recording-state-changed',{state:'recording',generation:7});h.emit('recording-started');await h.settle(500);fireEvent.click(h.get('.listening-row'));await h.settle(0);
    expect(h.invoke).toHaveBeenCalledWith('stop_recording',{generation:7});
    expect(h.invoke.mock.calls.filter(([cmd])=>cmd==='toggle_recording')).toHaveLength(1);
    expect(h.invoke.mock.calls.some(([cmd])=>cmd==='start_recording')).toBe(false);
  });
  it('a deliberate second click while the first start is still validating cancels it through the backend toggle',async()=>{
    const h=pillHarness();cleanup=()=>h.destroy();await h.settle(0);
    const invoke=h.invoke.getMockImplementation()!;
    // The backend owns the pending start: the first toggle awaits the license
    // wait, the second cancels it, which settles the first as not started.
    let release:(()=>void)|undefined;const routes:string[]=[];
    h.invoke.mockImplementation(async cmd=>{
      if(cmd!=='toggle_recording')return invoke(cmd);
      if(!release){await new Promise<void>(resolve=>{release=resolve;});routes.push('no_change');return 'no_change';}
      release();routes.push('cancelled_pending_start');return 'cancelled_pending_start';
    });
    h.emit('pill-pointer',{inside:true});await h.settle(120);
    fireEvent.click(h.get('.pill-rest-dot'));await h.settle(100);
    fireEvent.click(h.get('.pill-rest-dot'));await h.settle(0);
    expect(h.invoke.mock.calls.filter(([cmd])=>cmd==='toggle_recording')).toHaveLength(1); // double-click debounce
    await h.settle(200);
    // No recording-state event arrived: the island is still at rest (backend Idle).
    expect(['idle','peek']).toContain(h.get('.pill-root').dataset.state);
    fireEvent.click(h.get('.pill-rest-dot'));await h.settle(0);
    const toggles=h.invoke.mock.calls.filter(([cmd])=>cmd==='toggle_recording');
    expect(toggles).toEqual([['toggle_recording',{source:'pointer'}],['toggle_recording',{source:'pointer'}]]);
    expect(h.invoke.mock.calls.some(([cmd])=>cmd==='start_recording'||cmd==='stop_recording')).toBe(false);
    expect(routes).toEqual(['cancelled_pending_start','no_change']);
    const calls=h.invoke.mock.calls as unknown as Array<[string,{properties?:{action?:string}}?]>;
    const actions=calls.filter(([cmd])=>cmd==='record_observability_event').map(([,args])=>args?.properties?.action);
    expect(actions).toEqual(['cancel']);
    expect(h.root.textContent).not.toContain('Recording failed');
  });
  it('an older failed click cannot cover a newer click with a failure card',async()=>{
    const h=pillHarness();cleanup=()=>h.destroy();await h.settle(0);
    const invoke=h.invoke.getMockImplementation()!;
    let fail:((error:Error)=>void)|undefined;
    h.invoke.mockImplementation(async cmd=>{
      if(cmd!=='toggle_recording')return invoke(cmd);
      if(!fail)return new Promise((_resolve,reject)=>{fail=reject;});
      return 'start';
    });
    h.emit('pill-pointer',{inside:true});await h.settle(120);
    fireEvent.click(h.get('.pill-rest-dot'));await h.settle(300);
    fireEvent.click(h.get('.pill-rest-dot'));await h.settle(0);
    fail?.(new Error('late'));await h.settle(1500);
    expect(h.root.textContent).not.toContain('Recording failed');
  });
  it.each(['toggle','push_to_talk'])('pointer start supplies its source and surfaces failures in %s mode',async recording_mode=>{
    const h=pillHarness({recording_mode});cleanup=()=>h.destroy();await h.settle(0);
    const invoke=h.invoke.getMockImplementation()!;
    h.invoke.mockImplementation(async cmd=>{if(cmd==='toggle_recording')throw new Error('private provider payload');return invoke(cmd);});
    h.emit('pill-pointer',{inside:true});await h.settle(120);fireEvent.click(h.get('.pill-rest-dot'));await h.settle(1500);
    expect(h.invoke).toHaveBeenCalledWith('toggle_recording',{source:'pointer'});
    expect(h.root.textContent).toContain('Recording failed');expect(h.root.textContent).not.toContain('private provider payload');
  });
  it('same Polish list opens from start without ending recording',async()=>{
    const h=renderer();h.island.context({...h.island.machine.context,generation:1,show_start_card:true,polish:{will_run:true,style:'message',key_ok:true,keep_words:false}});h.island.start();await h.settle(300);fireEvent.click(h.get('.style-chip'));
    expect(h.get('.pill-root').dataset.state).toBe('pick');expect(h.island.machine.recording).toBe(true);await h.settle(1000);expect(h.island.machine.state).toBe('start');
    expect(h.host.querySelectorAll('.pick-option')).toHaveLength(quickFixture().polish.options.length);h.island.closeQuick();await h.settle(800);expect(h.island.machine.state).toBe('listening');
  });
  it('Esc observes without swallowing and pointer leave closes lists',async()=>{
    const h=renderer();await h.peek();fireEvent.click(h.get('.peek-style'));const event=new KeyboardEvent('keydown',{key:'Escape',cancelable:true});window.dispatchEvent(event);expect(event.defaultPrevented).toBe(false);expect(h.get('.pill-root').dataset.state).toBe('peek');
    fireEvent.click(h.get('.peek-language'));h.island.pointer({inside:false});await h.settle(400);expect(h.island.machine.state).toBe('rest');
  });
  it('no-mic copy and colour update from live options',async()=>{
    const h=renderer();await h.peek();h.island.quickOptions(quickFixture(false,true));expect(h.get('.peek-mic .quick-label').textContent).toBe('No mic');expect(h.get('.peek-mic').classList.contains('bad')).toBe(true);expect(h.get('.record').classList.contains('bad')).toBe(true);expect(h.get('.peek-hint').textContent).toBe('No mic — pick one below');
  });
  it.each(['top-left','top-center','top-right','bottom-left','bottom-center','bottom-right'] as PillIndicatorPosition[])('pins record to actual dot centre at %s within 1px',async anchor=>{
    const h=renderer();const geometry={anchor,anchorX:anchor.endsWith('-left')?11:anchor.endsWith('-right')?451:231,anchorY:anchor.startsWith('top-')?17:425};h.island.geometry(geometry);await h.peek();
    const surface=h.get('.pill-surface'),record=h.get('.record'),dot=dotCentre(geometry);
    // DOM local coordinates include the surface's 1px border.
    expect(Math.abs(parseFloat(surface.style.left)+1+parseFloat(record.style.left)+13-dot.x)).toBeLessThanOrEqual(1);
    expect(Math.abs(parseFloat(surface.style.top)+1+parseFloat(record.style.top)+13-dot.y)).toBeLessThanOrEqual(1);
  });
  it.each([true,false])('uses real hold/toggle caps on mac=%s',async mac=>{
    const h=renderer(mac);await h.peek();expect(h.get('.peek-hint').textContent).toBe(mac ? 'Hold ⌥Space to talk' : 'Hold CtrlAltSpace to talk');
    const options=quickFixture(!mac);options.shortcut_caps={mode:'toggle',keys:mac ? ['⌘','⇧','D'] : ['Ctrl','Shift','D']};h.island.quickOptions(options);
    expect(h.get('.peek-hint').textContent).toBe(mac ? 'Press ⌘⇧D to talk' : 'Press CtrlShiftD to talk');
    h.island.quickOptions({...options,shortcut_caps:{...options.shortcut_caps,mode:'hybrid'}});
    expect(h.get('.peek-hint').textContent).toBe(mac ? 'Tap or hold ⌘⇧D to talk' : 'Tap or hold CtrlShiftD to talk');
  });
  it('keeps native anchor authority while settings reload',async()=>{
    const h=pillHarness();cleanup=()=>h.destroy();await h.settle(1);h.emit('pill-geometry',{anchor:'top-right',anchorX:451,anchorY:17});h.emit('settings-changed');await h.settle(0);
    expect(h.get('.pill-root').dataset.pillPosition).toBe('top-right');expect(h.get('.pill-root').style.getPropertyValue('--pill-anchor-x')).toBe('451px');
  });
  it('hit target extends only upward and includes every expanded shape',async()=>{
    const h=renderer();await h.settle();
    expect(h.regions).toHaveBeenLastCalledWith([{x:221,y:405,width:20,height:20}],[]);await h.peek();await h.settle(1500);expect(h.regions).toHaveBeenLastCalledWith([{x:42,y:366,width:378,height:70}],[]);
  });
  it('settled peek and rest do not maintain requestAnimationFrame loops',async()=>{
    const h=renderer();const raf=vi.spyOn(window,'requestAnimationFrame');await h.peek();await h.settle(2000);raf.mockClear();await h.settle(500);expect(raf).not.toHaveBeenCalled();h.island.rest();await h.settle(2000);raf.mockClear();await h.settle(500);expect(raf).not.toHaveBeenCalled();
  });
  it.each(['transcribing', 'copied'] as const)('leaving a mic picker opened from a card preserves the %s capsule', async state => {
    const h = renderer();
    if (state === 'transcribing') h.island.work('transcribing');
    else h.island.outcome({ outcome: 'copied', words: 2, polished: false });
    h.island.note({ generation: 1, kind: 'mic_silent' });
    await h.settle(100);
    fireEvent.click(h.host.querySelector('[data-key="mic_silent"] .act')!);
    await h.settle(0);
    expect(h.island.machine.state).toBe(state);
    expect(h.get('.pill-root').dataset.state).toBe('pick');

    h.island.pointer({ inside: false });
    await h.settle(400);
    expect(h.island.machine.state).toBe(state);
    expect(h.get('.pill-root').dataset.state).toBe(state);
  });
  it('leaving a mic picker opened from peek still rests', async () => {
    const h = renderer();
    await h.peek();
    fireEvent.click(h.get('.peek-mic'));
    expect(h.get('.pill-root').dataset.state).toBe('pick');
    h.island.pointer({ inside: false, x: -100, y: -100 });
    await h.settle(400);
    expect(h.island.machine.state).toBe('rest');
    expect(h.get('.pill-root').dataset.state).toBe('idle');
  });
  it('restores a settled badge after the picker closes', async () => {
    const h = renderer();
    h.island.context({
      ...h.island.machine.context,
      generation: 1,
      polish: { will_run: true, style: 'message', key_ok: true, keep_words: false },
    });
    h.island.work('transcribing');
    await h.settle(500);
    const badge = h.get<HTMLElement>('.aibadge');
    expect(badge.hidden).toBe(false);
    expect(badge.style.opacity).toBe('1');

    h.island.note({ generation: 1, kind: 'mic_silent' });
    await h.settle(100);
    fireEvent.click(h.host.querySelector('[data-key="mic_silent"] .act')!);
    await h.settle(0);
    expect(h.get('.pill-root').dataset.state).toBe('pick');
    await h.settle(300);
    expect(badge.hidden).toBe(true);

    h.island.closeQuick();
    await h.settle(300);
    expect(badge.hidden).toBe(false);
    expect(badge.style.opacity).toBe('1');
  });
  it('does not let a fading-in badge leak over an open picker', async () => {
    const h = renderer();
    h.island.note({ generation: 1, kind: 'mic_silent' });
    h.island.context({
      ...h.island.machine.context,
      generation: 1,
      polish: { will_run: true, style: 'message', key_ok: true, keep_words: false },
    });
    h.island.work('transcribing');
    await h.settle(50);
    const badge = h.get<HTMLElement>('.aibadge');
    expect(badge.hidden).toBe(false);
    expect(Number(badge.style.opacity)).toBeGreaterThan(0);
    expect(Number(badge.style.opacity)).toBeLessThan(1);

    fireEvent.click(h.host.querySelector('[data-key="mic_silent"] .act')!);
    await h.settle(0);
    expect(h.get('.pill-root').dataset.state).toBe('pick');
    await h.settle(300);
    expect(badge.hidden).toBe(true);
  });
  it('transport hydrates and syncs all shared events, and dispatches IPC',async()=>{
    const h=pillHarness();cleanup=()=>h.destroy();let options=quickFixture();h.invoke.mockImplementation(async(cmd:string)=>cmd==='island_quick_options'?options:cmd==='get_settings'?{pill_indicator_mode:'always'}:null);await h.settle(1);
    for(const name of ['settings-changed','model-changed','audio-device-changed','polish-options-changed','ai-enabled-changed','sharing-status-changed','shortcut-settings-changed']) {
      options={...options,engine:{...options.engine,current:name}};h.emit(name);await h.settle(0);expect(h.get('.peek-engine').textContent).toBe(name);
    }
    h.emit('pill-pointer',{inside:true});await h.settle(900);fireEvent.click(h.get('.peek-style'));await h.settle(250);fireEvent.click(h.get('.pick-option'));await h.settle(0);expect(h.invoke).toHaveBeenCalledWith('island_quick_set',{kind:'polish',id:'style_Off'});
    h.emit('island-escape');expect(h.get('.pill-root').dataset.state).toBe('peek');fireEvent.click(h.get('.peek-gear'));expect(h.invoke).toHaveBeenCalledWith('island_action',{action:'open_settings'});
  });
});

describe('pick contracts',()=>{
  it('guard measures distance from opening point, not accumulated jitter',()=>{const guard=new PickGuard();guard.open(100,10,10);guard.pointer(12,12);expect(guard.allows(349)).toBe(false);expect(guard.allows(350)).toBe(true);guard.pointer(14,10);expect(guard.allows(101)).toBe(true);});
  it('selected row aligns on chip unless a canvas edge pulls the list in',()=>{const rows=quickRows(quickFixture(),'polish');const p=pickPlacement(new DOMRect(0,210,70,22),rows,false,442);expect(p.y+46+p.selected*30+15).toBe(221);const edge=pickPlacement(new DOMRect(0,10,70,22),rows,true,442);expect(edge.y).toBe(2);});
});
