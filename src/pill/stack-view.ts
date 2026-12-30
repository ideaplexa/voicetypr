import { FeedbackStack, type StackItem } from '@/pill/stack';
import { Spring, clamp } from '@/pill/spring';
import { icon } from '@/pill/icons';
import { AppIcon } from '@/pill/app-icon';
import { OutlineClock } from '@/pill/outline-clock';
import { deleteErrorCard, retryErrorCard, type CardCommand, type FeedbackCard } from '@/pill/feedback';
import type { PillGeometry } from '@/pill-geometry';
type Rect = {x:number;y:number;width:number;height:number};
interface View {
  el: HTMLElement;
  w: Spring;
  h: Spring;
  y: Spring;
  scale: Spring;
  alpha: number;
  targetAlpha: number;
  key: string;
  clock?: OutlineClock;
  appIcon?: AppIcon;
  pending?: object;
}
export class StackView {
  readonly stack = new FeedbackStack();
  private views = new Map<string,View>();
  private container: HTMLElement;
  private more: HTMLElement;
  private timer: number | undefined;
  private geometry: PillGeometry = {anchor:'bottom-center',anchorX:220,anchorY:414};
  private alpha = 0;
  private handoff: string | undefined;
  private snapshot = '';
  private destroyed = false;
  private buttonRects: Array<{ button: HTMLButtonElement; rect: DOMRect }> | undefined;
  private lastContainerLeft = '';
  private lastContainerTop = '';
  private lastContainerAnchor = '';
  private lastContainerOpacity = '';
  private lastContainerInert: boolean | undefined;
  private lastMoreText = '';
  private lastMoreHidden = true;
  private lastMoreEdge = '';
  private lastMoreTop: boolean | undefined;
  constructor(root: HTMLElement, private deps: {wake():void; changed():void; call(c:CardCommand):Promise<unknown>; announce(s:string):void; setTimeout:typeof window.setTimeout; clearTimeout(id:number):void; icon?(key:string):Promise<unknown>}) {
    this.container=document.createElement('div'); this.container.className='feedback-stack';
    this.more=document.createElement('span');this.more.className='stack-more';this.more.hidden=true;
    this.container.append(this.more);root.prepend(this.container);
  }
  get present() { return this.views.size > 0; }
  /** How far the displayed cards reach past their anchor, the deck behind the front card included. */
  get reach() {
    const shown=this.stack.displayed;
    if(!shown.length || this.alpha===0)return 0;
    const front=this.views.get(shown[shown.length-1].key);
    return Number(front?.el.dataset.naturalHeight ?? 54)+Math.min(2,shown.length-1)*19;
  }
  get active() { return this.stack.items.length > 0; }
  setGeometry(g:PillGeometry) {
    if (this.geometry.anchor === g.anchor && this.geometry.anchorX === g.anchorX && this.geometry.anchorY === g.anchorY) return;
    this.geometry = { anchor: g.anchor, anchorX: g.anchorX, anchorY: g.anchorY };
    this.buttonRects = undefined;
  }
  push(c:FeedbackCard, origin?:Rect, announce = true) {
    const existing=this.stack.items.find(i=>i.key===c.key);
    this.stack.push(c,performance.now());
    if (!existing && announce) this.deps.announce([c.title,c.sub].filter(Boolean).join(' · '));
    this.sync();
    const v=this.views.get(c.key);
    if (origin && v) {
      v.w.x=origin.width;v.h.x=origin.height;v.y.x= this.geometry.anchor.startsWith('top-') ? -24 : 24;
      v.scale.x=1; v.alpha=1; this.alpha=1;this.handoff=c.key;
    }
    this.schedule();this.deps.changed();this.deps.wake();
  }
  remove(key:string) { this.stack.advance(performance.now());this.stack.remove(key);this.sync();this.schedule();this.deps.changed();this.deps.wake(); }
  dropLive(generation?:number) { this.stack.advance(performance.now());this.stack.dropLive(generation);this.sync();this.schedule();this.deps.changed();this.deps.wake(); }
  resolveMicStatus(stage:'new_take'|'recording',generation?:number) { this.stack.advance(performance.now());this.stack.resolveMicStatus(stage,generation,key=>Boolean(this.views.get(key)?.pending));this.sync();this.schedule();this.deps.changed();this.deps.wake(); }
  // Tucking changes what shows, not the cards: re-render only when it expired one.
  tuck(tucked:boolean) { if(tucked===this.stack.tucked)return; const count=this.stack.items.length; this.stack.tuck(tucked,performance.now());if(this.stack.items.length!==count)this.sync();this.schedule();this.deps.wake(); }
  private schedule() {
    if(this.timer!==undefined)this.deps.clearTimeout(this.timer);
    const delay=this.stack.nextDelay;
    this.timer=delay===null ? undefined : this.deps.setTimeout(()=>{this.timer=undefined;this.stack.advance(performance.now());this.sync();this.schedule();this.deps.changed();this.deps.wake();},Math.max(1,delay));
  }
  private fill(view:View,item:StackItem): OutlineClock | undefined {
    const el=view.el;
    view.appIcon?.destroy();
    view.appIcon=undefined;
    el.className=`feedback-card ${item.tone}`;el.dataset.key=item.key;
    const glyph=document.createElement('span');glyph.className='card-glyph';glyph.innerHTML=icon(item.glyph ?? (item.key==='mic_dropped' || item.key==='mic_silent' ? 'mic-off' : item.key==='gpu_fallback' ? 'cpu' : item.key==='polish_skipped' ? 'star' : item.tone==='neutral' ? 'clock' : 'bang'),14);
    if(item.app) {
      const tile=document.createElement('div');tile.className='appico card-app';tile.setAttribute('aria-hidden','true');tile.innerHTML='<span class="letter"></span><img hidden alt="" />';
      const appIcon=new AppIcon(tile);
      appIcon.set(item.app.name,item.app.iconKey,this.deps.icon ?? (async () => null));
      view.appIcon=appIcon;
      glyph.replaceChildren(tile);
    }
    const txt=document.createElement('span');txt.className='card-text';
    const title=document.createElement('span');title.className='card-title';title.textContent=item.title;title.title=item.title;
    if(item.title.endsWith(' · Recording kept')) {title.textContent=item.title.slice(0,-17);const kept=document.createElement('span');kept.className='dim';kept.textContent=' · Recording kept';title.append(kept);}
    if(item.count>1 && !item.key.startsWith('escape_hint:')) {const count=document.createElement('span');count.className='card-count';count.textContent=`×${item.count}`;title.append(' ',count);}
    const sub=document.createElement('small');sub.textContent=item.sub;sub.hidden=!item.sub;txt.append(title);
    const actions=document.createElement('div');actions.className='card-actions';
    for(const a of item.actions) {
      const button=document.createElement('button');button.type='button';button.className='act';button.textContent=a.label;
      button.disabled=Boolean(this.views.get(item.key)?.pending);
      button.onclick=()=>{
        const activeView=this.views.get(item.key);
        if(!activeView || activeView.pending)return;
        const recoveryGeneration=item.recoveryGeneration;
        const request={};activeView.pending=request;
        for(const action of activeView.el.querySelectorAll<HTMLButtonElement>('.act')) action.disabled=true;
        this.deps.wake(); // Withdraw the native cursor target even with settled geometry.
        void this.deps.call(a.call).then(result=>{
          if(!this.destroyed && this.views.get(item.key)===activeView && activeView.pending===request){
            activeView.pending=undefined;
            if(result==='keep'){for(const action of activeView.el.querySelectorAll<HTMLButtonElement>('.act')) action.disabled=false; this.deps.wake();}
            else this.remove(item.key);
          }
        }).catch(error=>{
          if(this.destroyed)return;
          if(this.views.get(item.key)===activeView && activeView.pending===request) {
            activeView.pending=undefined;
            for(const action of activeView.el.querySelectorAll<HTMLButtonElement>('.act')) action.disabled=false;
            this.deps.wake();
          }
          const updated=this.stack.items.find(i=>i.key===item.key);
          if(updated && (error==='Requested local engine is not ready' || error==='Requested engine is not ready') && a.call.command==='retry_kept_dictation' && a.call.engine) {
            const unavailable=a.call.engine;
            this.push({...updated,actions:updated.actions.filter(action=>action.call.command!=='retry_kept_dictation' || action.call.engine!==unavailable)});
          }
          const actionableFailure=updated?.retryFailed && updated.recoveryGeneration!==recoveryGeneration;
          if((a.call.command==='retry_kept_dictation' || a.call.command==='transcribe_anyway') && !actionableFailure) this.push(retryErrorCard(error));
          if(a.call.command==='discard_kept_dictation') this.push(deleteErrorCard());
          if(a.call.command==='copy_last_pre_polish' && updated) {
            this.push({...updated,title:"Couldn’t copy the original",tone:'amber',actions:[],duration:3500});
          }
        });
      };actions.append(button);
    }
    const dismiss=document.createElement('button');dismiss.type='button';dismiss.className='round card-dismiss';dismiss.setAttribute('aria-label',item.closeLabel ?? 'Dismiss');dismiss.innerHTML=icon('close',12);dismiss.onclick=()=>{if(item.dismiss)void this.deps.call(item.dismiss).catch(()=>{});this.remove(item.key);};
    if(!item.sub && !item.actions.length) {
      el.classList.add('single-row');el.replaceChildren(glyph,txt,dismiss);
    } else if(item.closeOnTitle) {
      // The queue's cards: × on the title line, the reason and its one action on the line under the title.
      el.classList.add('close-on-title');
      const bottom=document.createElement('div');bottom.className='card-bottom';bottom.append(sub,actions);el.replaceChildren(glyph,txt,dismiss,bottom);
    } else {
      actions.append(dismiss);
      const bottom=document.createElement('div');bottom.className='card-bottom';bottom.append(sub,actions);el.replaceChildren(glyph,txt,bottom);
    }
    if(item.key.startsWith('escape_hint:')) {
      el.classList.add('escape-hint-card');
      // The card's own outline is the 2 s countdown; a handed-off card starts partly drained.
      const clock=new OutlineClock(item.tone),remaining=Math.max(0,(item.expiresAt ?? performance.now()+2000)-performance.now());
      clock.start(2000,remaining);el.append(clock.el);return clock;
    }
    return undefined;
  }
  private sync() {
    const signature=JSON.stringify(this.stack.items.map(i=>[i.key,i.count,i.title,i.sub,i.expiresAt,i.actions,i.closeLabel,i.app]));
    if(signature===this.snapshot)return;this.snapshot=signature;
    this.buttonRects=undefined;
    for(const item of this.stack.items) {
      let v=this.views.get(item.key);
      if(!v) {const el=document.createElement('div');this.container.append(el);v={el,w:new Spring(300),h:new Spring(54),y:new Spring(8),scale:new Spring(.96),alpha:0,targetAlpha:1,key:item.key};this.views.set(item.key,v);}
      const content=JSON.stringify([item.count,item.title,item.sub,item.expiresAt,item.actions,item.closeLabel,item.app]);
      if(v.el.dataset.content!==content) {v.clock=this.fill(v,item);v.el.dataset.content=content;}
    }
    const moreText=`+${this.stack.more}`;
    const moreHidden=!this.stack.more;
    if(this.lastMoreText!==moreText){this.lastMoreText=moreText;this.more.textContent=moreText;}
    if(this.lastMoreHidden!==moreHidden){this.lastMoreHidden=moreHidden;this.more.hidden=moreHidden;}
  }
  step(dt:number,reduced:boolean,landed:boolean,enabled=true) {
    if(this.handoff && landed) this.handoff=undefined;
    const displayed=this.stack.displayed;
    const target=enabled && (displayed.length || this.handoff) ? 1 : 0;
    if(this.views.size===0 && target===0 && this.alpha===0) {
      if(this.lastContainerInert!==true){this.lastContainerInert=true;this.container.inert=true;}
      if(this.lastContainerOpacity!=='0'){this.lastContainerOpacity='0';this.container.style.opacity='0';}
      if(!this.lastMoreHidden){this.lastMoreHidden=true;this.more.hidden=true;}
      return false;
    }
    this.alpha += Math.sign(target-this.alpha)*Math.min(Math.abs(target-this.alpha),dt/(target ? .18 : .12));
    let moving=this.alpha!==target;
    const wasPresent=this.present;
    const front=displayed.length ? displayed[displayed.length-1] : undefined;
    const frontView=front && this.views.get(front.key);
    // Measure once per content change, not on every animation frame.
    if(frontView && frontView.el.dataset.measured!==this.snapshot) {
      const el=frontView.el,hidden=el.hidden,back=el.classList.contains('back'),oldWidth=el.style.width,oldHeight=el.style.height;
      el.hidden=false;el.classList.remove('back');
      el.style.width='max-content';el.style.height='auto';
      // The border box is untransformed: promoted cards can still be scaled at either back depth.
      const natural=Math.ceil(parseFloat(getComputedStyle(el).width))||el.offsetWidth;
      const width=Math.min(360,Math.max(236,natural || 360));
      el.style.width=`${width}px`;
      el.dataset.naturalWidth=String(width);
      el.dataset.naturalHeight=String(el.offsetHeight || (front.sub || front.actions.length ? 70 : 34));
      el.dataset.measured=this.snapshot;
      el.style.width=oldWidth;el.style.height=oldHeight;el.hidden=hidden;el.classList.toggle('back',back);
    }
    const width=Number(frontView?.el.dataset.naturalWidth ?? 300),height=Number(frontView?.el.dataset.naturalHeight ?? 54);
    const top=this.geometry.anchor.startsWith('top-'), direction=top ? 1 : -1;
    for(const [key,v] of this.views) {
      const index=displayed.findIndex(i=>i.key===key);
      const alive=this.stack.items.some(i=>i.key===key), isDisplayed=index>=0, depth=isDisplayed ? displayed.length-1-index : 0;
      v.targetAlpha=(isDisplayed && depth<3 || alive && key===this.handoff) ? 1 : 0;
      v.w.to=width;v.h.to=height;v.y.to=direction*Math.min(2,depth)*19;v.scale.to=1-Math.min(2,depth)*.05;
      for(const s of [v.w,v.h,v.y,v.scale]) moving=s.step(dt,reduced)||moving;
      v.alpha+=Math.sign(v.targetAlpha-v.alpha)*Math.min(Math.abs(v.targetAlpha-v.alpha),dt/(alive ? .2 : .08));
      moving=v.alpha!==v.targetAlpha||moving;
      v.el.hidden=depth>2 || v.alpha===0;v.el.inert=!isDisplayed || depth!==0;
      v.el.classList.toggle('back',depth>0);v.el.style.zIndex=String(alive ? 3-depth : 4);
      v.el.style.width=`${Math.max(12,v.w.x)}px`;v.el.style.height=`${Math.max(12,v.h.x)}px`;
      v.clock?.size(Math.max(12,v.w.x),Math.max(12,v.h.x),20);
      v.el.style.opacity=String(v.alpha);v.el.style.transform=`translateY(${v.y.x}px) scale(${v.scale.x})`;
      v.el.style.transformOrigin=top ? '50% 0' : '50% 100%';
      if(!alive && v.alpha===0){v.appIcon?.destroy();v.el.remove();this.views.delete(key);this.buttonRects=undefined;}
    }
    if(moving) this.buttonRects=undefined;
    const left=`${this.geometry.anchorX}px`, topPx=`${this.geometry.anchorY+direction*24}px`, opacity=String(clamp(this.alpha)), inert=target===0;
    if(this.lastContainerLeft!==left){this.lastContainerLeft=left;this.container.style.left=left;}
    if(this.lastContainerTop!==topPx){this.lastContainerTop=topPx;this.container.style.top=topPx;}
    if(this.lastContainerAnchor!==this.geometry.anchor){this.lastContainerAnchor=this.geometry.anchor;this.container.dataset.anchor=this.geometry.anchor;}
    if(this.lastContainerOpacity!==opacity){this.lastContainerOpacity=opacity;this.container.style.opacity=opacity;}
    if(this.lastContainerInert!==inert){this.lastContainerInert=inert;this.container.inert=inert;}
    const moreText=`+${Math.max(0,displayed.length-3)}`, moreHidden=displayed.length<=3, moreEdge=`${height+44}px`;
    if(this.lastMoreText!==moreText){this.lastMoreText=moreText;this.more.textContent=moreText;}
    if(this.lastMoreHidden!==moreHidden){this.lastMoreHidden=moreHidden;this.more.hidden=moreHidden;}
    if(this.lastMoreTop!==top || this.lastMoreEdge!==moreEdge){
      if(this.lastMoreTop!==undefined && this.lastMoreTop!==top) this.more.style[this.lastMoreTop?'top':'bottom']='';
      this.lastMoreTop=top;this.lastMoreEdge=moreEdge;
      this.more.style[top?'top':'bottom']=moreEdge;
    }
    if(wasPresent && !this.present) this.deps.changed();
    return moving;
  }
  /** Card rectangles from the spring values and the CSS anchor rules; never measured from the DOM. */
  rects():Rect[] {
    if(this.container.inert || !this.views.size)return [];
    const top=this.geometry.anchor.startsWith('top-'),centre=this.geometry.anchor.endsWith('-center'),right=this.geometry.anchor.endsWith('-right');
    const cx=this.geometry.anchorX,cy=this.geometry.anchorY+(top ? 24 : -24);
    const out:Rect[]=[];
    for(const v of this.views.values()) {
      if(v.el.hidden)continue;
      // Boxes hug the container's corner; scale pivots on the anchored edge, translateY is unscaled.
      const w=Math.max(12,v.w.x),h=Math.max(12,v.h.x),s=v.scale.x,sw=w*s,sh=h*s;
      const left=centre ? cx-w/2 : right ? cx-w : cx,boxTop=top ? cy : cy-h;
      out.push({x:left+w/2-sw/2,y:(top ? boxTop : boxTop+h-sh)+v.y.x,width:sw,height:sh});
    }
    return out;
  }
  pointer(x?:number,y?:number) {
    if(this.container.inert || !this.views.size)return;
    // Measure all button rects before mutating classes to avoid read-write layout thrashing.
    if(!this.buttonRects) {
      this.buttonRects=[...this.container.querySelectorAll<HTMLButtonElement>('button')].map(button=>({button,rect:button.getBoundingClientRect()}));
    }
    for(const {button,rect:r} of this.buttonRects) {
      button.classList.toggle('hov',x!==undefined&&y!==undefined&&x>=r.left&&x<=r.right&&y>=r.top&&y<=r.bottom);
    }
  }
  destroy(){
    this.destroyed=true;
    if(this.timer!==undefined)this.deps.clearTimeout(this.timer);
    for(const v of this.views.values()) v.appIcon?.destroy();
    this.views.clear();
    this.buttonRects=undefined;
    this.container.remove();
  }
}
