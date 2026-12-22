#!/usr/bin/env python3
"""Lume's mark and section icons: the one source of the Android drawables (../src/main/res)
and of the SVGs of the F79 preview. Run it after a change: brand.py [svg folder]."""
import os,sys
HERE=os.path.dirname(os.path.abspath(__file__))
OUT=sys.argv[1] if len(sys.argv)>1 else None; AND=os.path.join(HERE,'..','src','main','res')
def rr(x,y,w,h,r):
    return f"M{x+r:g} {y:g}H{x+w-r:g}A{r:g} {r:g} 0 0 1 {x+w:g} {y+r:g}V{y+h-r:g}A{r:g} {r:g} 0 0 1 {x+w-r:g} {y+h:g}H{x+r:g}A{r:g} {r:g} 0 0 1 {x:g} {y+h-r:g}V{y+r:g}A{r:g} {r:g} 0 0 1 {x+r:g} {y:g}Z"
def circ(x,y,r): return f"M{x-r:g} {y:g}A{r:g} {r:g} 0 1 1 {x+r:g} {y:g}A{r:g} {r:g} 0 1 1 {x-r:g} {y:g}Z"
def star(x,y,r):
    # the spark of docs/assets/lumeos-logo.svg (r=38.5)
    k=r/38.5; p=lambda a,b:f"{x+a*k:.2f} {y+b*k:.2f}"
    return (f"M{p(0,-38.5)}C{p(4.1,-16.4)} {p(16.4,-4.1)} {p(38.5,0)}C{p(16.4,4.1)} {p(4.1,16.4)} {p(0,38.5)}"
            f"C{p(-4.1,16.4)} {p(-16.4,4.1)} {p(-38.5,0)}C{p(-16.4,-4.1)} {p(-4.1,-16.4)} {p(0,-38.5)}Z")
def lin(x1,y1,x2,y2,*st): return dict(t='l',c=(x1,y1,x2,y2),s=st)
def rad(x,y,r,*st): return dict(t='r',c=(x,y,r),s=st)
def P(d,fill=None,a=1,stroke=None,sw=0,clip=None,eo=False,cap=False): return dict(d=d,fill=fill,a=a,stroke=stroke,sw=sw,clip=clip,eo=eo,cap=cap)

# ---- the mark, on the adaptive icon's 108 grid, inside its 66 safe circle
STEM=rr(35,32,17,44,8.5); FOOT=rr(35,59,40,17,8.5); SPARK=star(67.2,44.6,13)
FULL="M0 0H108V108H0Z"
BG=[P(FULL,lin(20,16,90,96,(0,'#2F8BFF',1),(.5,'#0A74F2',1),(1,'#0B2F78',1))),
    P(FULL,rad(40,30,58,(0,'#7DE4FF',.62),(.5,'#38B6FF',.16),(1,'#38B6FF',0)))]
FG=[P(STEM,lin(43,32,43,76,(0,'#FFFFFF',1),(1,'#DDF0FF',.94))),
    P("M34 48H53V77H34Z",lin(43,48,43,60,(0,'#2C7BE8',0),(1,'#2C7BE8',.42)),clip=STEM),
    P(FOOT,lin(35,59,75,76,(0,'#C6EDFF',.96),(.42,'#A9DCFF',.76),(1,'#8CCBFF',.6))),
    P(rr(33,57,21,21,10.5),lin(43,59,43,76,(0,'#FFFFFF',.5),(1,'#FFFFFF',.95)),clip=FOOT),
    P(rr(35.5,59.5,39,16,8),None,stroke=lin(50,59,57,76,(0,'#FFFFFF',.98),(.5,'#FFFFFF',.25),(1,'#FFFFFF',.7)),sw=1),
    P(SPARK,lin(58,33,76,57,(0,'#FFFFFF',1),(1,'#D9F3FF',1)))]
# stem and spark solid, foot at 55 %: the alpha outlives the system's tint
K=.86; k=lambda v:round(54+(v-54)*K,2); q=round(8.5*K,2)
MONO=[P(rr(k(35),k(32),round(17*K,2),round(44*K,2),q),'#FFFFFF'),
      P(f"M{k(52)} {k(59)}H{k(66.5)}A{q} {q} 0 0 1 {k(66.5)} {k(76)}H{k(43.5)}A{q} {q} 0 0 0 {k(52)} {k(67.5)}Z",'#FFFFFF',.55),P(star(k(67.2),k(44.6),13*K),'#FFFFFF')]
# status bar: 24 dp, a solid silhouette
NOTIF=[P(rr(3,2.5,7,19,3.5),'#FFFFFF'),P(rr(3,14.5,18,7,3.5),'#FFFFFF'),P(star(16.8,7.4,5.6),'#FFFFFF')]

# ---- section glyphs, 24 grid: the back plate at 50 %, the front one solid
W='#FFFFFF'; B=.5
S={}
S['sidecar']=('Segunda tela','#5C9DFF','#2563EB',[P(rr(2,4.5,16,11.5,2.8),W,B),P(rr(13,8,9,12.5,2.4),W)])
S['clipboard']=('Área de transferência','#FFB84D','#F2761A',[P(rr(9,2.5,12,14.5,3),W,B),P(rr(3.5,6.5,12,15,3)+rr(6.4,11,6.2,1.7,.85)+rr(6.4,14.6,4.2,1.7,.85),W,eo=True)])
S['universal']=('Controle universal','#8B7DFF','#5B46E8',[P(rr(2,4,15.5,12,2.8),W,B),P("M10.6 8.2C10.2 7.2 11.1 6.3 12.1 6.7L21.3 10.4C22.5 10.9 22.4 12.5 21.2 12.9L17.6 14C17.2 14.1 16.9 14.4 16.8 14.8L15.6 18.4C15.2 19.6 13.6 19.6 13.1 18.5Z",W)])
S['fone']=('Fone','#FF78B8','#E63984',[P("M4.4 14.5V12A7.6 7.6 0 0 1 19.6 12V14.5",None,B,stroke=W,sw=2.6,cap=True),P(rr(2.6,12.4,5.4,8.4,2.5),W),P(rr(16,12.4,5.4,8.4,2.5),W)])
S['rotinas']=('Rotinas','#D27AFF','#9333E0',[P(circ(12,12,9.6),W,B*.9),P("M13.2 5.2C13.4 4.3 12.3 3.8 11.7 4.5L6.9 11.4C6.4 12.1 6.9 13 7.7 13H10.9L10 18.7C9.9 19.7 11 20.2 11.6 19.4L17 12.3C17.5 11.6 17 10.7 16.2 10.7H12.5Z",W)])
S['noite']=('Ao apagar a tela','#5A6690','#262D47',[P(rr(3.5,2,12,20,3.2),W,B),P("M13.4 8.2C14 7.7 14.8 8.3 14.6 9A5 5 0 0 0 20.6 14.9C21.3 14.7 21.9 15.4 21.4 16A6.7 6.7 0 1 1 13.4 8.2Z",W)])
S['tela']=('Tela','#3FD0FA','#0B8FE0',[P(rr(2.5,3.5,19,17,4),W,B*.9),P("M12.7 7.2H16.3A1.8 1.8 0 0 1 18.1 9V12.2M11.3 16.8H7.7A1.8 1.8 0 0 1 5.9 15V11.8",None,1,stroke=W,sw=2.3,cap=True)])
S['animacoes']=('Animações','#FF7A6B','#E8364F',[P(circ(7.2,12,5.2),W,.3),P(circ(11.4,12,5.2),W,.45),P(circ(16.4,12,5.2),W)])
S['rede']=('Rede','#43DB82','#12A657',[P(rr(2.6,14.5,3.9,6,1.6),W),P(rr(7.6,11,3.9,9.5,1.6),W),P(rr(12.6,7.3,3.9,13.2,1.6),W),P(rr(17.6,3.5,3.9,17,1.6),W,B)])
S['adb']=('ADB sem fio','#4A5262','#1D2129',[P(rr(2,3.5,20,17,4),W,.32),P("M6.8 9L10 12L6.8 15M12.6 15.4H17",None,1,stroke=W,sw=2.3,cap=True)])
S['wallpaper']=('Papel de parede','#FF9E6B','#D9489A',[P(rr(2.5,3.5,19,17,4),W,B*.9),P("M4.6 17.2L8.4 12.4C8.9 11.8 9.8 11.8 10.3 12.4L12 14.4L13.5 12.7C14 12.1 14.9 12.1 15.4 12.7L19.3 17C19.9 17.7 19.4 18.6 18.6 18.6H5.4C4.5 18.6 4 17.8 4.6 17.2Z",W),P(circ(15.7,8.4,1.9),W)])
S['saude']=('Saúde do sistema','#14CFAE','#00837A',[P("M12 2.2L18.9 4.7C19.9 5.1 20.5 6 20.5 7V11.6C20.5 16.6 17 20.3 12.7 21.8C12.2 22 11.8 22 11.3 21.8C7 20.3 3.5 16.6 3.5 11.6V7C3.5 6 4.1 5.1 5.1 4.7Z",W,B),P("M8.3 12L11 14.7L15.9 9.4",None,1,stroke=W,sw=2.5,cap=True)])
S['ajustes']=('Ajustes','#9AA3B5','#5B6375',[P(rr(2.5,6.1,19,2.8,1.4),W,B),P(rr(2.5,15.1,19,2.8,1.4),W,B),P(circ(15.6,7.5,3.7),W),P(circ(8.4,16.5,3.7),W)])

SQ100="M 50 0 C 87 0 100 13 100 50 C 100 87 87 100 50 100 C 13 100 0 87 0 50 C 0 13 13 0 50 0 Z"
n=0
def svgbody(ps,cur=False):
    global n; defs='';b=''
    def paint(f):
        nonlocal defs; global n
        if f is None: return 'none'
        if isinstance(f,str): return 'currentColor' if cur else f
        n+=1; i=f'g{n}'
        st=''.join(f'<stop offset="{o}" stop-color="{c}" stop-opacity="{a}"/>' for o,c,a in f['s'])
        if f['t']=='l': x1,y1,x2,y2=f['c']; defs+=f'<linearGradient id="{i}" gradientUnits="userSpaceOnUse" x1="{x1}" y1="{y1}" x2="{x2}" y2="{y2}">{st}</linearGradient>'
        else: x,y,r=f['c']; defs+=f'<radialGradient id="{i}" gradientUnits="userSpaceOnUse" cx="{x}" cy="{y}" r="{r}">{st}</radialGradient>'
        return f'url(#{i})'
    for p in ps:
        c=''
        if p['clip']: n+=1; defs+=f'<clipPath id="g{n}"><path d="{p["clip"]}"/></clipPath>'; c=f' clip-path="url(#g{n})"'
        s=f' stroke="{paint(p["stroke"])}" stroke-width="{p["sw"]}"'+(' stroke-linecap="round" stroke-linejoin="round"' if p['cap'] else '') if p['stroke'] else ''
        op=f' opacity="{p["a"]:g}"' if p['a']!=1 else ''
        eo=' fill-rule="evenodd"' if p['eo'] else ''
        b+=f'<path d="{p["d"]}" fill="{paint(p["fill"])}"{eo}{s}{op}{c}/>'
    return (f'<defs>{defs}</defs>' if defs else '')+b
def svg(name,box,body):
    if not OUT: return
    open(f'{OUT}/{name}.svg','w').write(f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="{box}">{body}</svg>')
def argb(c,a): return f'#{round(a*255):02X}{c[1:]}'
def vd(name,dp,vp,ps,glyph=None):
    ps=[dict(p,g=0) for p in ps]+[dict(p,g=1) for p in glyph or []]; opened=False
    o=[f'<?xml version="1.0" encoding="utf-8"?>','<!-- Generated by brand/tools/brand.py: edit there. -->',
       '<vector xmlns:android="http://schemas.android.com/apk/res/android"','    xmlns:aapt="http://schemas.android.com/aapt"',
       f'    android:width="{dp}dp" android:height="{dp}dp"',f'    android:viewportWidth="{vp}" android:viewportHeight="{vp}">']
    for p in ps:
        if p['g'] and not opened:
            opened=True; o.append('    <group android:translateX="21" android:translateY="21" android:scaleX="2.4167" android:scaleY="2.4167">')
        ind='    '
        if p['clip']: o+=[f'    <group>',f'        <clip-path android:pathData="{p["clip"]}" />']; ind='        '
        at=[f'android:pathData="{p["d"]}"'];ch=[]
        if p['eo']: at.append('android:fillType="evenOdd"')
        for k,al in(('fill','fillAlpha'),('stroke','strokeAlpha')):
            f=p[k]
            if f is None: continue
            if p['a']!=1: at.append(f'android:{al}="{p["a"]:g}"')
            if isinstance(f,str): at.append(f'android:{k}Color="{f}"'); continue
            g='android:type="linear" android:startX="%g" android:startY="%g" android:endX="%g" android:endY="%g"'%f['c'] if f['t']=='l' else 'android:type="radial" android:centerX="%g" android:centerY="%g" android:gradientRadius="%g"'%f['c']
            ch+=[f'<aapt:attr name="android:{k}Color">',f'    <gradient {g}>']+[f'        <item android:offset="{a}" android:color="{argb(c,b)}" />' for a,c,b in f['s']]+['    </gradient>','</aapt:attr>']
        if p['stroke']:
            at.append(f'android:strokeWidth="{p["sw"]:g}"')
            if p['cap']: at+=['android:strokeLineCap="round"','android:strokeLineJoin="round"']
        o.append(ind+'<path '+(' '.join(at))+(' />' if not ch else '>'))
        if ch: o+=[ind+'    '+l for l in ch]+[ind+'</path>']
        if p['clip']: o.append('    </group>')
    if opened: o.append('    </group>')
    open(f'{AND}/drawable/{name}.xml','w').write('\n'.join(o+['</vector>',''])) 
if __name__=='__main__':
    for d in filter(None,(OUT,AND+'/drawable',AND+'/mipmap-anydpi-v26')): os.makedirs(d,exist_ok=True)
    # what a launcher shows: the middle 72, under One UI's squircle
    clip=f'<clipPath id="m"><path transform="translate(18 18) scale(.72)" d="{SQ100}"/></clipPath>'
    svg('icon','18 18 72 72',f'<defs>{clip}</defs><g clip-path="url(#m)">{svgbody(BG)}{svgbody(FG)}</g>')
    svg('bg','0 0 108 108',svgbody(BG)); svg('fg','0 0 108 108',svgbody(FG)); svg('mono','18 18 72 72',svgbody(MONO,True))
    svg('mark','26 26 56 56',svgbody(FG)); svg('notif','0 0 24 24',svgbody(NOTIF,True))
    vd('ic_lume_bg',108,108,BG);vd('ic_lume_fg',108,108,FG);vd('ic_lume_mono',108,108,MONO);vd('ic_lume_notification',24,24,NOTIF)
    open(AND+'/mipmap-anydpi-v26/ic_launcher.xml','w').write('''<?xml version="1.0" encoding="utf-8"?>
<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">
    <background android:drawable="@drawable/ic_lume_bg" />
    <foreground android:drawable="@drawable/ic_lume_fg" />
    <monochrome android:drawable="@drawable/ic_lume_mono" />
</adaptive-icon>
''')
    for k,(t,a,b,ps) in S.items():
        svg('g-'+k,'0 0 24 24',svgbody(ps,True)); vd('ic_s_'+k,24,24,ps)
        g=lin(15,6,85,96,(0,a,1),(1,b,1)); sh=lin(50,0,50,55,(0,W,.2),(1,W,0))
        RIM='M50 1C86.5 1 99 13.5 99 50C99 86.5 86.5 99 50 99C13.5 99 1 86.5 1 50C1 13.5 13.5 1 50 1Z'
        vd('ic_section_'+k,48,100,[P(SQ100,g),P(SQ100,sh),P(RIM,None,.18,stroke=W,sw=1.4)],ps)
        svg('s-'+k,'0 0 100 100',svgbody([P(SQ100,g),P(SQ100,sh)])+f'<g transform="translate(21 21) scale(2.4167)">{svgbody(ps)}</g>'
            +'<path d="M 50 1 C 86.5 1 99 13.5 99 50 C 99 86.5 86.5 99 50 99 C 13.5 99 1 86.5 1 50 C 1 13.5 13.5 1 50 1 Z" fill="none" stroke="#fff" stroke-opacity=".18" stroke-width="1.4"/>')
