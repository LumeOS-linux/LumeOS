"use strict";
// Variants of the F63 study. Numbers with a source carry it in plano/relatorios/scroll-macos-f63.md.

/* ── wheel acceleration, IOHID-shaped ─────────────────────────────────────────────
 * IOHIDScrollAccelerator: the history (≤ 9 events) resets when the direction
 * changes or after 500 ms; an interval over 150 ms ends the window. The speed
 * of the wheel then picks a multiplier from a curve that saturates.
 * The curve itself is an estimate (the real gain of a physical mouse has no
 * source): 1× up to accRef detents/s, then rate/accRef, capped at accMax.
 * It reads the RATE of detents (sum of v120 / time), never the event count,
 * so the hi-res wheel (15 pieces per detent) does not inflate it.            */
class Accel{
  constructor(p){ this.p=p; this.h=[]; this.dir=0; }
  mult(lines,now){
    const P=this.p; if(!P.accOn) return 1;
    const d=Math.sign(lines), last=this.h.length?this.h[this.h.length-1][0]:null;
    if(d!==this.dir || (last!=null && now-last>500)) this.h=[];
    this.dir=d; this.h.push([now,Math.abs(lines)]);
    while(this.h.length>1 && now-this.h[0][0]>P.accWin) this.h.shift();
    if(this.h.length<2) return 1;
    const span=Math.max(now-this.h[0][0],8);
    let sum=0; for(let i=1;i<this.h.length;i++) sum+=this.h[i][1];
    return clamp((sum/(span/1000))/P.accRef,1,P.accMax);
  }
}

/* A curve from `from` to `to` in `dur` ms: position and velocity (px/s). */
function curveAt(a,now){
  const u=clamp((now-a.start)/a.dur,0,1);
  if(u>=1) return [a.to,0,true];
  const D=a.to-a.from;
  return [a.from+D*a.bz.y(u), D*a.bz.slope(u)/a.dur*1000, false];
}

/* Base of the curve models: a destination, a curve to it, and the trackpad
 * path (1:1, with optional momentum and rubber band) shared by all.        */
class CurveBase{
  constructor(p){ this.p=p; this.off=0; this.a=null; this.acc=new Accel(p); this.mom=null; this.pv=null; this.lastPx=null; this.over=0; this.back=null; }
  now(now){ return this.a? curveAt(this.a,now) : [this.off,0,true]; }
  wheel(lines,now,max){
    this.mom=null; this.back=null; this.over=0;
    const m=this.acc.mult(lines,now);
    const base=clamp(this.a?this.a.to:this.off,0,max);
    this.go(clamp(base+lines*this.p.notch*m,0,max),now,max);
  }
  pixels(px,now,max){
    this.a=null; this.mom=null; this.back=null;
    const dt=this.lastPx==null?16:Math.max(4,now-this.lastPx); this.lastPx=now;
    const v=px/dt*1000; this.pv=this.pv==null?v:this.pv*0.6+v*0.4;
    let o=this.off+px;
    if(this.p.rubber && (o<0||o>max)){ // stretch: the finger's overscroll, rubber-banded
      this.over += (o<0? o : o-max); o=clamp(o,0,max);
    } else if(this.over){ this.over=0; }
    this.off=clamp(o,0,max);
  }
  release(now){
    this.lastPx=null;
    if(this.over){ this.back={from:this.over,t:now}; this.pv=null; return; }
    if(this.p.momentum && this.pv!=null && Math.abs(this.pv)>this.p.minFling) this.mom={v:this.pv,t:now};
    this.pv=null;
  }
  edge(){ // displayed stretch beyond an edge: (1 − 1/(x·c/d + 1))·d
    const x=Math.abs(this.over), d=520, c=this.p.rubberC||0.55;
    return x? Math.sign(this.over)*(1-1/(x*c/d+1))*d : 0;
  }
  frame(now,max){
    if(this.back){ const t=(now-this.back.t)/1000; this.over=this.back.from*Math.exp(-t/this.p.backTau);
      if(Math.abs(this.over)<0.3){ this.over=0; this.back=null; return false; } return true; }
    if(this.mom){
      const m=this.mom, dt=Math.max(0,now-m.t); m.t=now;
      const d=this.momDecay(Math.abs(m.v)), nv=m.v*Math.pow(d,dt);
      this.off += (m.v-nv)/(-Math.log(d))/1000; m.v=nv;
      if(this.off<=0||this.off>=max){ this.off=clamp(this.off,0,max); this.mom=null; return false; }
      if(Math.abs(nv)<this.p.stopV){ this.mom=null; return false; }
      return true;
    }
    if(!this.a) return false;
    const [p,,done]=curveAt(this.a,now); this.off=clamp(p,0,max);
    if(done){ this.a=null; return false; } return true;
  }
  momDecay(){ return this.p.decel; }
  stop(){ this.a=null; this.mom=null; }
  busy(){ return !!(this.a||this.mom||this.back); }
}

/* B · AppKit as it is: no animation at all. The step enters whole on the next
 * frame (zgx #1537: 14–25 ms after the detent); detents within one frame add. */
class AppKit extends CurveBase{
  go(to){ this.off=to; this.a=null; }
}

/* C · Chromium on the Mac (NSScrollAnimationEnabled = YES).
 * cc::ScrollOffsetAnimationCurve, kEaseInOutWithInverseDelta:
 *   bezier (0.42, 0, 0.58, 1); frames = clamp(14 − |Δ|/60, 6, 12) at 60 Hz.
 * UpdateTarget keeps the speed: T' = min(dur(Δ'), 2.5·Δ'/v), and the first
 * control point becomes (0.42, 0.42·s) with s = v·T'/Δ'.                     */
class Chromium extends CurveBase{
  dur(d){ return clamp(this.p.fBase - Math.abs(d)/this.p.fSlope, this.p.fMin, this.p.fMax)/60*1000; }
  go(to,now){
    const [cur,v]=this.now(now); const D=to-cur;
    if(Math.abs(D)<0.5){ this.off=to; this.a=null; return; }
    let T=this.dur(D), y1=0;
    if(this.a && v*D>0){
      T=Math.min(T, 2.5*Math.abs(D)/Math.abs(v)*1000);
      T=Math.max(T,1000/60);
      const s=v*(T/1000)/D; y1=Math.min(0.42*s,1);
    }
    this.off=cur; this.a={from:cur,to,start:now,dur:T,bz:bezier(0.42,y1,0.58,1)};
  }
}

/* D · Firefox (Bezier physics, the release default, also on the Mac).
 * dur = clamp(2.0 × mean of the last 3 event intervals, 50, 200) ms; the first
 * event assumes intervals of 100 ms. A retarget keeps the speed:
 * CP1 = (0.25/√(1+s²), 0.25·s/√(1+s²)), CP2 = (0.6, 1), s = v·T/Δ.
 * With a hi-res wheel streaming every ~10 ms the tail shortens to 50 ms (the
 * content follows the wheel); a lone detent glides 200 ms.                   */
class Firefox extends CurveBase{
  go(to,now){
    const [cur,v]=this.now(now); const D=to-cur;
    // the interval history
    if(!this.a || this.lastEv==null || now-this.lastEv>this.p.histReset){ this.iv=[100,100,100]; }
    else { this.iv.push(Math.min(now-this.lastEv,this.p.ivCap)); this.iv.shift(); }
    this.lastEv=now;
    if(Math.abs(D)<0.5){ this.off=to; this.a=null; return; }
    const mean=(this.iv[0]+this.iv[1]+this.iv[2])/3;
    const T=clamp(this.p.ratio*mean,this.p.minDur,this.p.maxDur);
    let x1=0.25, y1=0;
    if(this.a && v*D>0){ const s=v*(T/1000)/D, n=Math.sqrt(1+s*s); x1=0.25/n; y1=Math.min(0.25*s/n,1); }
    this.off=cur; this.a={from:cur,to,start:now,dur:T,bz:bezier(x1,y1,0.6,1)};
  }
}

/* E · Today's numbers, made smooth (a proposal): today's exponential glide,
 * but chasing the destination with a critically damped spring, so a detent
 * bends the speed instead of jumping it. Never passes the destination.       */
class Mola2 extends CurveBase{
  go(to){ this.to=to; this.a=null; if(this.v==null) this.v=0; }
  now(){ return [this.off,this.v||0,true]; }
  frame(now,max){
    const dt=Math.min(0.05,Math.max(0,(now-(this.t||now))/1000)); this.t=now;
    if(this.to==null) return super.frame(now,max);
    const w=this.p.omega; const x=this.off-this.to, v=this.v||0, e=Math.exp(-w*dt), B=v+w*x;
    let nx=(x+B*dt)*e, nv=(B-w*(x+B*dt))*e;
    if(x!==0 && Math.sign(nx)!==Math.sign(x)){ nx=0; nv=0; }
    this.off=clamp(this.to+nx,0,max); this.v=nv;
    if(Math.abs(nx)<0.3 && Math.abs(nv)<20){ this.off=this.to; this.v=0; this.to=null; return false; }
    return true;
  }
  wheel(lines,now,max){ this.mom=null; const m=this.acc.mult(lines,now); const base=this.to==null?this.off:this.to; this.go(clamp(base+lines*this.p.notch*m,0,max)); }
  pixels(px,now,max){ this.to=null; this.v=0; super.pixels(px,now,max); }
  stop(){ super.stop(); this.to=null; this.v=0; }
  busy(){ return this.to!=null || super.busy(); }
}

/* Momentum of the Mac as WebKit emulates it (MomentumEventDispatcher):
 * × 0.975 every 8 ms for a strong fling, towards 0.91 under 250 px/s.        */
class MacPad extends AppKit{
  momDecay(v){ const a = v>=250? this.p.alphaFast : this.p.alphaSlow+(this.p.alphaFast-this.p.alphaSlow)*(v/250); return Math.pow(a,1/8); }
}

// ── parameters ──
const ACC = {accOn:true,accRef:10,accMax:8,accWin:150};
const ACC_SPEC = [["grp","Aceleração (forma do IOHID; curva estimada)"],["accOn","acelera",null,[["true","sim"],["false","não"]]],["accRef","1× até (degraus/s)",1],["accMax","teto ×",0.5],["accWin","janela (ms)",10]];
const PAD = {momentum:true,decel:0.998,minFling:120,stopV:12,rubber:false,rubberC:0.55,backTau:80,gap:60};
const PAD_SPEC = [["grp","Trackpad"],["momentum","inércia ao soltar",null,[["true","sim"],["false","não"]]],["decel","inércia: × por ms",0.0005],["stopV","para abaixo de (px/s)",1],["gap","«soltou» após (ms) sem evento",5],
  ["rubber","elástico na borda (quique)",null,[["false","não"],["true","sim"]]],["rubberC","elástico c",0.05],["backTau","volta τ (ms)",5]];
const BAR_MAC = {w:6,margin:3,pad:6,minKnob:26,hit:16,grow:true,wHover:10,marginHover:3,track:true,
  hold:500,fade:250,fadeQuad:false,aRest:0.5,aIn:0.5,aHover:0.5,aDrag:0.5,click:"page",pageFrac:0.875,pageOverlap:40,pageDur:200,holdDelay:500,holdRepeat:50};

const tomlOf=(model,p,b,extra)=>`[scroll.wheel]\nmodel = "${model}"\nnotch = ${p.notch}\n${extra||""}accel = ${p.accOn}\naccel_ref = ${p.accRef}\naccel_max = ${p.accMax}\n\n[scroll.bar]\nwidth = ${b.w}\nwidth_hover = ${b.wHover}\nhold_ms = ${b.hold}\nfade_ms = ${b.fade}\nclick = "${b.click}"\npage_ms = ${b.pageDur}\nrepeat_after_ms = ${b.holdDelay}\nrepeat_every_ms = ${b.holdRepeat}`;

Object.assign(window.VARIANTS,{
  appkit:{tag:"B",name:"macOS nativo (AppKit)",Model:AppKit,p:{notch:10,...ACC,...PAD,momentum:false},
    spec:[["grp","Degrau"],["notch","px por linha (AppKit: 10)",1],...ACC_SPEC],bar:{...BAR_MAC},barSpec:BAR_SPEC,
    desc:"O que o macOS faz de verdade com roda de degrau: <b>não anima</b>. O passo entra inteiro no quadro seguinte, 10 pt por linha, e a aceleração do IOHID faz o giro rápido ir longe.",
    toml:(p,b)=>tomlOf("immediate",p,b)},
  chromium:{tag:"C",name:"macOS + Chromium (animado)",Model:Chromium,p:{notch:40,fBase:14,fSlope:60,fMin:6,fMax:12,...ACC,...PAD},
    spec:[["grp","Degrau (cc::ScrollOffsetAnimationCurve)"],["notch","px por degrau (40)",1],["fBase","quadros: 14 − |Δ|/x, base",1],["fSlope","… x",5],["fMin","mín. quadros (6 = 100 ms)",1],["fMax","máx. quadros (12 = 200 ms)",1],...ACC_SPEC],bar:{...BAR_MAC},barSpec:BAR_SPEC,
    desc:"O Chromium no Mac com «rolagem animada» ligada: curva 0,42/0,58 de 100 a 200 ms (quanto mais longe, mais curta), e um degrau no meio do caminho <b>emenda sem perder velocidade</b>.",
    toml:(p,b)=>tomlOf("chromium",p,b,`min_frames = ${p.fMin}\nmax_frames = ${p.fMax}\n`)},
  firefox:{tag:"D",name:"Firefox (adapta ao giro)",Model:Firefox,p:{notch:40,ratio:2,minDur:50,maxDur:200,ivCap:150,histReset:200,...ACC,...PAD},
    spec:[["grp","Degrau (ScrollAnimationBezierPhysics)"],["notch","px por degrau (40)",1],["ratio","duração = x × intervalo",0.1],["minDur","mín. (ms)",5],["maxDur","máx. (ms)",5],...ACC_SPEC],bar:{...BAR_MAC},barSpec:BAR_SPEC,
    desc:"A física do Firefox (também no Mac): a duração é 2× o intervalo entre eventos (50–200 ms). Um degrau solto desliza 200 ms; girando, o conteúdo <b>acompanha a roda</b> com 50 ms de cauda. Emenda sem perder velocidade.",
    toml:(p,b)=>tomlOf("adaptive",p,b,`interval_ratio = ${p.ratio}\nmin_ms = ${p.minDur}\nmax_ms = ${p.maxDur}\n`)},
  mola:{tag:"E",name:"Hoje, sem serrote",Model:Mola2,p:{notch:40,omega:28,...ACC,...PAD},
    spec:[["grp","Degrau"],["notch","px por degrau",1],["omega","mola ω (rad/s)",1],...ACC_SPEC],bar:{...BAR_MAC},barSpec:BAR_SPEC,
    desc:"Proposta: os 40 px de hoje, perseguidos por uma mola criticamente amortecida (ω = 28 ≈ o τ de hoje), em vez do salto exponencial. A velocidade nunca salta e nunca passa do ponto.",
    toml:(p,b)=>tomlOf("spring",p,b,`omega = ${p.omega}\n`)},
  // pointer section
  ptrHoje:{...window.VARIANTS.hoje},
  ptrMac:{tag:"B",name:"macOS: próxima página",Model:AppKit,p:{notch:10,...ACC,...PAD},spec:[],bar:{...BAR_MAC},barSpec:BAR_SPEC,
    desc:"Barra overlay como o Chromium imita no Mac: aparece na hora, some 500 ms depois em 250 ms, cresce 6→10 px no hover com a trilha. Trilha = <b>página</b> (87,5% ou h−40) animada em até 200 ms; segurar repete a cada 50 ms após 500 ms. Alt: vai ao ponto.",
    toml:(p,b)=>tomlOf("immediate",p,b)},
  ptrSpot:{tag:"C",name:"macOS: local clicado",Model:AppKit,p:{notch:10,...ACC,...PAD},spec:[],bar:{...BAR_MAC,click:"spot"},barSpec:BAR_SPEC,
    desc:"A outra opção dos Ajustes do macOS: o clique na trilha leva a bolinha até o ponteiro e já fica agarrada para arrastar. Alt: página.",
    toml:(p,b)=>tomlOf("immediate",p,b)},
  // trackpad section
  padHoje:{...window.VARIANTS.hoje},
  padMac:{tag:"B",name:"macOS (inércia do WebKit)",Model:MacPad,p:{notch:10,...ACC,...PAD,alphaFast:0.975,alphaSlow:0.91},
    spec:[...PAD_SPEC,["alphaFast","× a cada 8 ms (forte)",0.005],["alphaSlow","× a cada 8 ms (< 250 px/s)",0.005]],bar:{...BAR_MAC},barSpec:[],
    desc:"Dedo 1:1; ao soltar, a inércia que o WebKit usa para imitar a do Mac: × 0,975 a cada 8 ms (perto de 0,91 devagar).",
    toml:()=>""},
  padIos:{tag:"C",name:"iOS (UIScrollView .normal)",Model:AppKit,p:{notch:10,...ACC,...PAD,decel:0.998},
    spec:[...PAD_SPEC],bar:{...BAR_MAC},barSpec:[],
    desc:"Dedo 1:1; inércia 0,998 por ms (UIKit, desliza mais longe). Elástico na borda (c = 0,55, volta τ 80 ms) disponível nos números, desligado.",
    toml:()=>""},
});
window.VARIANTS.ptrHoje={...window.VARIANTS.hoje, tag:"A"};
window.VARIANTS.padHoje={...window.VARIANTS.hoje, tag:"A"};
window.ORDER_WHEEL=["hoje","appkit","chromium","firefox","mola"];
window.ORDER_POINTER=["ptrHoje","ptrMac","ptrSpot"];
window.ORDER_PAD=["padHoje","padMac","padIos"];

/* ───────── Suave A/B/C (21/12, after the owner: «smooth scrolling that is smooth») ─────────
 * All three: the destination of a burst adds up (never restarts), the speed never jumps,
 * nothing passes the destination, and the position is stepped once per frame (rAF).      */

/* Suave A · a soft spring: critically damped, chasing the accumulated destination.
 * T = time for a lone detent to settle (99 %): ω = 6.64 / T.                            */
class SuaveMola extends Mola2{
  frame(now,max){ this.p.omega = 6.64/(this.p.T/1000); return super.frame(now,max); }
}

/* Suave B · «Chrome smooth scrolling» without the slow start: every detent re-aims a
 * curve of fixed length T that starts at the speed already there and eases out
 * (cubic Hermite: p(u) = s·u + (3−2s)·u² + (s−2)·u³, s = v·T/Δ; from rest s = 3, an
 * ease-out cubic). When the speed is more than the curve can start with, T shortens
 * (T = 3Δ/v), as Chromium's UpdateTarget does (min(T, 2.5Δ/v)).                        */
function hermite(s){ return {y:u=>s*u+(3-2*s)*u*u+(s-2)*u*u*u, slope:u=>s+2*(3-2*s)*u+3*(s-2)*u*u}; }
/* A frame drawn now is seen on the next refresh: Suave B shows where its curve is then, so the
 * first frame after a detent already moves (the engine's LEAD, iced_widget::scroll_motion).
 * One clock: a detent on the way takes the curve from the last frame shown (its position and
 * speed there), so what is on screen never jumps, back or on, whatever the detent does.     */
const LEAD = 16.667;
class SuaveCurva extends CurveBase{
  go(to,now,max){
    to=clamp(to,0,max);
    const ref=(this.a && this.shownT!=null && now<this.shownT+2*LEAD)? this.shownT : now;   // the moment on screen, while frames come
    const live=!!this.a && ref-this.a.start < this.a.dur;          // a curve that ended is rest
    let cur=this.off, v=0;
    if(live){ const [p,pv]=curveAt(this.a,ref); if(p>=0 && p<=max){ cur=p; v=pv; } }
    const D=to-cur;
    if(Math.abs(D)<1e-3){ this.shownT=null; this.a=Math.abs(to-this.off)>0? {from:to,to,start:now,dur:1e-6,bz:hermite(0)} : null; return; }
    let T=this.p.T, s;
    if(live && v*D>0){ s=v*(T/1000)/D; if(s>3){ T=3*Math.abs(D)/Math.abs(v)*1000; s=3; } }
    else if(live) s=0;            // turning back: from a stop, where it shows
    else { s=this.p.s0; this.shownT=null; }
    this.a={from:cur,to,start:live?ref:now,dur:Math.max(T,1000/120),bz:hermite(s)};
  }
  frame(now,max){
    if(this.mom||this.back||!this.a) return super.frame(now,max);
    const t=Math.max(now+LEAD,this.a.start);
    const [p,,done]=curveAt(this.a,t);
    this.off=clamp(p,0,max);
    if(done || p<0 || p>max){ this.a=null; this.shownT=null; return false; }
    this.shownT=t; return true;
  }
  stop(){ super.stop(); this.shownT=null; }
  pixels(px,now,max){ this.shownT=null; super.pixels(px,now,max); }
}

/* Suave C · impulse and friction: a detent adds speed (Δ/τf) instead of a destination;
 * the speed fades with τf, and what is shown follows it with a short lag τr, so it
 * starts soft and the total travel is exactly the detents'. Bursts merge by speed.     */
class SuaveImpulso extends CurveBase{
  constructor(p){ super(p); this.vin=0; this.v=0; this.t=null; }
  wheel(lines,now,max){
    this.mom=null; const m=this.acc.mult(lines,now);
    const D=lines*this.p.notch*m;
    if(this.vin*D<0){ this.vin=0; this.v=0; }     // the other way: stop first
    this.vin += D/(this.p.tf/1000);
  }
  frame(now,max){
    if(this.mom||this.back) return super.frame(now,max);
    if(this.t==null) this.t=now;
    let dt=Math.min(50,Math.max(0,now-this.t)); this.t=now;
    const tf=this.p.tf, tr=this.p.tr;
    while(dt>0){ const h=Math.min(1,dt); dt-=h;
      this.vin*=Math.exp(-h/tf); this.v+=(this.vin-this.v)*(1-Math.exp(-h/tr)); this.off+=this.v*h/1000; }
    if(this.off<0||this.off>max){ this.off=clamp(this.off,0,max); this.vin=0; this.v=0; }
    if(Math.abs(this.v)<4 && Math.abs(this.vin)<4){ this.vin=0; this.v=0; this.t=null; return false; }
    return true;
  }
  pixels(px,now,max){ this.vin=0; this.v=0; super.pixels(px,now,max); }
  stop(){ super.stop(); this.vin=0; this.v=0; this.t=null; }
  busy(){ return Math.abs(this.v)>=4 || Math.abs(this.vin)>=4 || super.busy(); }
}

const ACC_S = {accOn:true,accRef:10,accMax:5,accWin:150};
Object.assign(window.VARIANTS,{
  suaveA:{tag:"Suave A",name:"mola macia",Model:SuaveMola,p:{notch:40,T:300,omega:22,...ACC_S,...PAD},
    spec:[["grp","Degrau"],["notch","px por degrau",1],["T","um giro assenta em (ms)",10],...ACC_SPEC],bar:{...BAR_MAC},barSpec:BAR_SPEC,
    desc:"A mola (E) mais macia: o conteúdo persegue o destino acumulado com uma mola sem quique. Um degrau solto assenta em ~300 ms; girando, os degraus viram um movimento só.",
    toml:(p,b)=>tomlOf("spring",p,b,`settle_ms = ${p.T}\n`)},
  suaveB:{tag:"Suave B",name:"Chrome sem o começo lento",Model:SuaveCurva,p:{notch:40,T:200,s0:3,...ACC_S,...PAD},
    spec:[["grp","Degrau"],["notch","px por degrau",1],["T","duração por giro (ms)",10],["s0","arranque (3 = sai rápido, 1,5 = mais suave)",0.25],...ACC_SPEC],bar:{...BAR_MAC},barSpec:BAR_SPEC,
    desc:"Como o smooth scrolling do Chrome: cada giro é uma curva de 200 ms. Aqui ela começa já andando (sem o ease-in) e termina devagar; um giro no meio do caminho continua da velocidade em que está.",
    toml:(p,b)=>tomlOf("curve",p,b,`duration_ms = ${p.T}\nstart_slope = ${p.s0}\n`)},
  suaveC:{tag:"Suave C",name:"impulso e atrito",Model:SuaveImpulso,p:{notch:40,tf:110,tr:28,...ACC_S,...PAD},
    spec:[["grp","Degrau"],["notch","px por degrau",1],["tf","atrito: τ do deslize (ms)",5],["tr","arranque: τ (ms)",2],...ACC_SPEC],bar:{...BAR_MAC},barSpec:BAR_SPEC,
    desc:"Cada giro empurra o conteúdo (dá velocidade) e o atrito freia; giros seguidos somam velocidade, como uma rodinha que embala. O arranque é amaciado; a distância total é exatamente a dos degraus.",
    toml:(p,b)=>tomlOf("impulse",p,b,`friction_ms = ${p.tf}\nrise_ms = ${p.tr}\n`)},
});
window.ORDER_WHEEL=["hoje","suaveA","suaveB","suaveC"];
