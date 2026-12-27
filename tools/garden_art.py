#!/usr/bin/env python3
"""Draws the artwork of the Garden look and bakes it into `assets/garden`.

    python3 tools/garden_art.py [path to a headless Chromium]

Everything is hand-written SVG. The script writes three images at two pixels
per point (the scenery by day and by night, and the small sprites, which the
app tints at night) and `src/garden/sprites.rs`, which says where each sprite
is. Only needed after changing the artwork; the app itself needs no Python.
"""
import glob, math, os, random, re, subprocess, sys, tempfile

cos, sin, pi = math.cos, math.sin, math.pi
GY = 214  # the ground line of the drawings
BUR = (182, 738)
def MX(y): return 21

DAY=dict(sky=['#6fc3e8','#a9dff0','#fdf0cf'],glow='#fff4c2',hill=['#a8d3b8','#8cc58e','#77b765'],wood=['#86bba2','#5fa377'],roof=['#c65a3f','#7a4632'],wall='#fff1d8',soil=['#5d3f2c','#4a3124','#33211a'],peb=['#8a6a50','#a08468','#6f523d'],bark=['#8b6243','#6b4831','#b58a5f'],can=['#2c6e45','#3c8a4e','#5fae55','#9ad162'],stem='#2f7a3f',leaf=['#3f9448','#6bb84f'],dead='#9a7a58',fall=['#d9702c','#e79a3a','#b0502a'],
 pet=dict(daisy=('#ffffff','#e3e8f5','#ffc62e'),cosmos=('#f26fae','#cf4a92','#ffcf45'),sunflower=('#ffc425','#f09a1c','#5a3519'),poppy=('#f04a3a','#c92f2c','#2c1a1c'),bluebell=('#5f7be8','#3f57c4','#fff'),lupin=('#8f5fd6','#b98af0','#e6cbff'),tulip=('#ff8a5a','#e8613c','#fff'),dead=('#cf9a5c','#b07a45','#8a5c38')),
 turf=['#3f8a3f','#5a4126'],grass=['#4f9f45','#6db84c','#3c8640','#8bcb57'],trail='#234236',rim='#fffbd0',bur=['#5b3d2a','#1f120d','#a57a55'],sign=['#8a5e3c','#5f3e28'],signink='#fff5e0',hi='#ffd84d',hiink='#3a2608',snail=['#e2b98b','#c9764a','#8a4527'],tb='#ffffffd9',tbi='#1f3d33',sink='#fff3df',sdim='#dcc3a6',sa='#b5e588',sd='#ffb08a',sheet='#fcfffa',ink='#1d3a2d',chip='#e4f1dc',btn='#2b7a45',bt='#fff',ln='#48614f',fbg='#2c1b12',tbe='#ffffff',at='#1c7336',dt='#ac3f16',ab='#e2f5d8',db='#fde8da',aw='#c3ecb1',dw='#fcd2b8',vine='#3f8a45',kw='#7a3fb5',fn='#0b6884',nu='#a02a54')
NIGHT=dict(sky=['#0c1a3a','#1f3560','#4a5a86'],glow='#c9d6ff',hill=['#2b4a6a','#22455a','#1f4a49'],wood=['#213d5b','#18374a'],roof=['#6a3a48','#3a2432'],wall='#a99a9c',soil=['#33262f','#271d27','#19131b'],peb=['#5a4a55','#6b5a62','#463842'],bark=['#6a4d47','#4d3737','#98809a'],can=['#12303a','#1a4348','#275a55','#4b8468'],stem='#4f9a5e',leaf=['#4c945c','#7cc07a'],dead='#94795f',fall=['#d07a45','#e0a052','#a8583a'],
 pet=dict(daisy=('#fbf8ff','#cfcdf0','#ffd65c'),cosmos=('#ff8fc4','#d865a5','#ffe07a'),sunflower=('#ffd04a','#ee9f35','#4a2c1c'),poppy=('#ff6b5c','#dd4748','#2a171c'),bluebell=('#8ba2ff','#6178e0','#fff'),lupin=('#a97cf0','#cda6ff','#ecd9ff'),tulip=('#ffa070','#f07a52','#fff'),dead=('#cf9a5c','#b07a45','#8a5c38')),
 turf=['#235646','#2c2026'],grass=['#2b6650','#3c7f58','#1f5245','#4f9563'],trail='#fff1c4',rim='#dfe9ff',bur=['#40303a','#0f090e','#7f6a86'],sign=['#6a4a3a','#432d27'],signink='#ffeed4',hi='#f3dc6a',hiink='#33260a',snail=['#c9a98a','#a8654e','#6d3a30'],tb='#22335f',tbi='#f3ecd8',sink='#f8ecdd',sdim='#c3afb0',sa='#a5e08c',sd='#ffab86',sheet='#15211f',ink='#e6f0e2',chip='#26382f',btn='#f3dc6a',bt='#2a2208',ln='#a3baad',fbg='#120c12',tbe='#7f93c4',at='#93dc84',dt='#f5a27a',ab='#1d3a28',db='#422a20',aw='#29573a',dw='#693a27',vine='#5fae62',kw='#c9acff',fn='#8bd5e8',nu='#ffb394')

def petal(l,w): return f'M0 0C{-w} {-l*.35} {-w*.9} {-l*.95} 0 {-l}C{w*.9} {-l*.95} {w} {-l*.35} 0 0z'

def ring(n,l,w,fill,off=0,op=1): return ''.join(f'<path d="{petal(l,w)}" fill="{fill}" opacity="{op}" transform="rotate({off+i*360/n:.1f})"/>' for i in range(n))

def head(sp,open_,c):
    p=c['pet'][sp]; a,b,e=p; g=c['stem']
    if sp=='dead': return f'<path d="{petal(15,6)}" fill="{a}" transform="rotate(168)"/><path d="{petal(13,4)}" fill="{b}" transform="rotate(200)"/><path d="{petal(12,4)}" fill="{b}" transform="rotate(140)"/><circle r="4.5" fill="{e}"/>'
    if not open_:
        A,B=c['leaf']
        if sp in('daisy','cosmos','poppy','tulip'):
            return f'<path d="{petal(20,4.5)}" fill="{a}"/><path d="{petal(16,8)}" fill="{A}"/><path d="{petal(15,3.2)}" fill="{B}" transform="rotate(6)"/><path d="M-6 -2q6 5 12 0q-1 5 -6 5q-5 0 -6 -5z" fill="{g}"/>'
        if sp=='sunflower':
            return f'<g transform="rotate(12)"><path d="{petal(24,7)}" fill="{a}"/>'+''.join(f'<path d="{petal(21-abs(q)*2,5)}" fill="{[A,B][q%2]}" transform="rotate({q*17})"/>' for q in(-3,3,-2,2,-1,1,0))+f'<ellipse cy="-1" rx="8" ry="4.500" fill="{g}"/></g>'
        if sp=='lupin':
            return ''.join(f'<ellipse cx="{q*(6-i*.5)*.7:.1f}" cy="{-i*4.4+abs(q)*1.5:.1f}" rx="{(6-i*.5)*.55:.1f}" ry="3.500" fill="{a if i==0 and q==0 else [A,B][(i+q)%2]}"/>' for i in range(9) for q in(-1,1,0))
        if sp=='lupin':
            o=''
            for i in range(9):
                w=7.5-i*.7
                for s in(-1,0,1): o+=f'<ellipse cx="{s*w*.75:.1f}" cy="{-i*4.6+abs(s)*1.5:.1f}" rx="{w*.52:.1f}" ry="3.6" fill="{[b,a][(i+s)%2] if i<5 else c["leaf"][1]}"/>'
            return o
        if sp=='bluebell':
            o=f'<path d="M0 0q3 -13 17 -13" fill="none" stroke="{g}" stroke-width="2.4" stroke-linecap="round"/>'
            for x,y in((5,-8),(11,-12),(17,-13)): o+=f'<path d="M{x} {y}q-3.5 4 0 11q3.5 -7 0 -11z" fill="{a}"/><path d="M{x} {y-1}q-4.500 4 -1.500 9h3q3 -5 -1.500 -9z" fill="{B}"/>'
            return o
        if sp=='sunflower': return f'<g transform="rotate(14)"><ellipse cy="-8" rx="10.5" ry="10" fill="{c["leaf"][0]}"/>'+''.join(f'<path d="{petal(18,3.4)}" fill="{[a,b][i%2]}" transform="translate(0 -4) rotate({-36+i*12})"/>' for i in range(7))+''.join(f'<path d="{petal(15,4.6)}" fill="{c["leaf"][i%2]}" transform="translate(0 0) rotate({-52+i*26})"/>' for i in range(5))+'</g>'
        l=21 if sp=='tulip' else 17
        return f'<path d="{petal(l,9)}" fill="{a}"/><path d="{petal(l-2,4.5)}" fill="{b}" transform="translate(2 0) rotate(8)"/><path d="M-6.5 -4q1 -5 -1.5 -9q7 2 8 8q2 -6 8 -8q-3 4 -1.5 9q-6.5 9 -13 0z" fill="{g}"/>'
    if sp=='daisy': return ring(15,17,3.3,b)+ring(15,16,3,a,12)+f'<circle r="6" fill="{e}"/><circle cx="-1.5" cy="-1.5" r="3" fill="#fff" opacity=".3"/>'
    if sp=='cosmos': return ring(8,18,7,b,10)+ring(8,17,5.5,a,10)+f'<circle r="4.8" fill="{e}"/>'+''.join(f'<circle cx="{5*cos(i):.1f}" cy="{5*sin(i):.1f}" r="1.1" fill="#a86a12"/>' for i in range(7))
    if sp=='sunflower': return ring(18,23,4.6,b)+ring(18,20,4,a,10)+f'<circle r="9.5" fill="{e}"/>'+''.join(f'<circle cx="{math.sqrt(i)*1.75*cos(i*2.4):.1f}" cy="{math.sqrt(i)*1.75*sin(i*2.4):.1f}" r=".9" fill="#c98a3a"/>' for i in range(24))
    if sp=='poppy': return ''.join(f'<path d="M0 2C-17 0 -17 -19 0 -18C17 -19 17 0 0 2z" fill="{[b,a][i%2]}" transform="rotate({i*90+20})"/>' for i in range(4))+f'<circle r="5" fill="{e}"/>'+''.join(f'<circle cx="{7*cos(i*.7):.1f}" cy="{7*sin(i*.7):.1f}" r="1.1" fill="{e}"/>' for i in range(9))
    if sp=='tulip': return f'<path d="M-11 -20q5 3 6 7q2 -9 5 -12q3 3 5 12q1 -4 6 -7q4 22 -11 24q-15 -2 -11 -24z" fill="{a}"/><path d="M0 -25q6 14 0 28q-6 -14 0 -28z" fill="{b}"/>'
    if sp=='bluebell':
        o=f'<path d="M0 0q3 -15 21 -14" fill="none" stroke="{g}" stroke-width="2.4" stroke-linecap="round"/>'
        for x,y in((4,-8),(12,-13),(20,-14)): o+=f'<path d="M{x-4} {y+1}q4 -5 8 0q0 7 3 11l-3.6 -1.6l-3.4 2.6l-3.4 -2.6l-3.6 1.6q3 -4 3 -11z" fill="{a}"/><path d="M{x} {y}v10" stroke="{b}" stroke-width="1.4"/>'
        return o
    o=''
    for i in range(12):
        w=12-i*.8
        for s in(-1,-.35,.35,1): o+=f'<ellipse cx="{s*w*.75:.1f}" cy="{-i*4.4+abs(s)*2:.1f}" rx="{w*.33:.1f}" ry="3.7" fill="{[a,b,a,e][int(i+s*3)%4]}"/>'
    return o

def icon(sp,op,c):
    if sp=='dead' and op: return f'<svg width="28" height="28" viewBox="-17 -20 34 34"><path d="M-9 10q3 -10 2 -18h14q-1 8 3 18z" fill="{c["bark"][2]}"/><ellipse cy="-8" rx="7" ry="3" fill="#f0d3a0"/><ellipse cy="-8" rx="3.500" ry="1.400" fill="none" stroke="#9a6d3c"/></svg>'
    if sp=='bluebell':
        a,b,_=c['pet'][sp]; g=c['stem']
        x='<path d="M-9 13Q-10 -13 3 -10" fill="none" stroke="%s" stroke-width="2.600" stroke-linecap="round"/>'%c['leaf'][1]
        x+=f'<path d="M-4 -9q7 -7 14 0q0 11 5 17l-6 -2l-6 4l-6 -4l-6 2q5 -6 5 -17z" fill="{a}"/><path d="M3 -10v17" stroke="{b}" stroke-width="2"/>' if op else f'<path d="M3 -10q-9 9 0 21q9 -12 0 -21z" fill="{a}"/><path d="M3 -12q-10 8 -4 17h8q6 -9 -4 -17z" fill="{c["leaf"][1]}"/>'
        v=(2,0,17)
    elif sp=='lupin': x=head(sp,op,c).split('<ellipse'); x='<ellipse'.join(x[:(6 if op else 7)*(4 if op else 3)+1]); v=(0,-11,16) if op else (0,-13,17)
    else:
        x=head(sp,op,c); v={'daisy':(0,0,19),'cosmos':(0,0,19),'sunflower':(0,0,25),'poppy':(0,0,21),'tulip':(0,-12,17),'dead':(0,5,13)}[sp] if op or sp=='dead' else {'sunflower':(3,-9,16),'tulip':(0,-10,14)}.get(sp,(0,-8,12.5))
    a,b,k=v; return f'<svg width="28" height="28" viewBox="{a-k} {b-k} {2*k} {2*k}">{x}</svg>'

def taper(pts,w0,w1,col):
    o='';n=26
    (x0,y0),(x1,y1),(x2,y2),(x3,y3)=pts
    B=lambda t:((1-t)**3*x0+3*t*(1-t)**2*x1+3*t*t*(1-t)*x2+t**3*x3,(1-t)**3*y0+3*t*(1-t)**2*y1+3*t*t*(1-t)*y2+t**3*y3)
    L_,R=[],[]
    for i in range(n+1):
        t=i/n; x,y=B(t); a,b=B(min(1,t+.01)),B(max(0,t-.01)); dx,dy=a[0]-b[0],a[1]-b[1]; m=math.hypot(dx,dy) or 1; w=(w0+(w1-w0)*t)/2
        L_.append(f'{x-dy/m*w:.1f} {y+dx/m*w:.1f}'); R.append(f'{x+dy/m*w:.1f} {y-dx/m*w:.1f}')
    return f'<path d="M{"L".join(L_+R[::-1])}z" fill="{col}"/>'

def blades(r,n,y,h0,h1,cols,x0=0,x1=1280):
    o=''
    for i in range(n):
        x=r.uniform(x0,x1); h=r.uniform(h0,h1); l=r.uniform(-6,6); w=r.uniform(1.2,2.2); b=y(x)
        o+=f'<path d="M{x-w:.1f} {b:.1f}Q{x:.1f} {b-h*.6:.1f} {x+l:.1f} {b-h:.1f}Q{x+w:.1f} {b-h*.5:.1f} {x+w:.1f} {b:.1f}z" fill="{r.choice(cols)}"/>'
    return o

def tree(c, night):
    CP = False
    r = random.Random(11)
    o = ''
    # tree
    bk=c['bark']
    o+=taper([(128,170),(128,214),(24,214),(MX(300),300)],46,9,bk[0])+taper([(118,180),(134,226),(222,214),(318,262)],40,4,bk[0])+taper([(190,226),(214,232),(226,240),(262,247)],7,.5,bk[0])
    o+=f'<path d="M66 {GY+14}C100 192 104 150 100 84H142C138 150 146 188 192 {GY+14}C160 {GY+22} 100 {GY+22} 66 {GY+14}z" fill="{bk[0]}"/><path d="M100 84C104 150 100 192 66 {GY+14}C80 {GY+17} 92 {GY+18} 102 {GY+18}C118 180 114 140 113 84z" fill="{bk[1]}"/><path d="M138 90C135 150 142 184 170 {GY+4}" stroke="{bk[2]}" stroke-width="3" fill="none" opacity=".8" stroke-linecap="round"/>'
    o+=''.join(f'<path d="M{x} {y}q3 20 -1 {l}" stroke="{bk[1]}" stroke-width="1.6" fill="none"/>' for x,y,l in((124,118,34),(129,146,40),(120,168,26)))
    o+=taper([(128,128),(160,118),(190,122),(268,112)],11,3,bk[0])+taper([(112,120),(86,100),(66,96),(44,84)],10,3,bk[0])
    for px,py,rx,ry,n in((60,66,70,42,150),(176,50,86,46,190),(112,30,92,42,190),(236,84,42,24,70),(28,96,34,22,50)):
        for i in range(n):
            a=r.uniform(0,2*pi); q=math.sqrt(r.random()); x=px+rx*q*cos(a); y=py+ry*q*sin(a); lit=(x-px)/rx*.55-(y-py)/ry*.75+r.uniform(-.4,.4)
            k=0 if i<n*.35 else (1 if lit<0 else 2 if lit<.62 else 3); s=r.uniform(8,14) if k==0 else r.uniform(5,8.5)
            o+=f'<ellipse cx="{x:.0f}" cy="{y:.0f}" rx="{s*1.25:.1f}" ry="{s*.72:.1f}" fill="{c["can"][k]}" transform="rotate({r.randint(-50,50)} {x:.0f} {y:.0f})"/>'
    if night: # owl
        o+=f'<g transform="translate(200 113)"><path d="M-11 8q-3 -26 11 -27q14 1 11 27q-11 8 -22 0z" fill="#8b6b50"/><path d="M-10 -14l-2 -8l8 4zM10 -14l2 -8l-8 4z" fill="#8b6b50"/><ellipse cy="2" rx="6.5" ry="8" fill="#cdb08d"/><circle cx="-4.6" cy="-10" r="4.8" fill="#fff2c4"/><circle cx="4.6" cy="-10" r="4.8" fill="#fff2c4"/><circle cx="-4.2" cy="-10" r="2.3" fill="#20160f"/><circle cx="4.2" cy="-10" r="2.3" fill="#20160f"/><path d="M-1.8 -7h3.6l-1.8 4z" fill="#f0a23c"/></g>'
    else:
        o+=f'<g transform="translate(203 112)"><path d="M-22 5l11 -9l3 6z" fill="#8c3b2b"/><path d="M-13 2q0 -13 12 -14q3 -7 9 -6q8 1 8 9q-1 14 -15 16q-10 1 -14 -5z" fill="#c4553a"/><path d="M2 -4q7 1 13 -3q-2 12 -13 13q-6 -4 0 -10z" fill="#ffd9a8"/><path d="M15 -12l8 2l-8 3z" fill="#f2a33a"/><circle cx="10" cy="-12" r="1.7" fill="#23160f"/><path d="M0 7v5M5 6v6" stroke="#5a3a28" stroke-width="1.6"/></g>'
    return o

def burrow(c):
    o = ''
    fx,fy=BUR
    o+=f'<g transform="translate({fx-182} {fy-738})"><path d="M-40 800Q30 792 62 762Q78 704 122 694Q150 682 184 688Q232 684 258 712Q280 736 274 764Q272 780 246 783Q180 790 120 785Q60 790 -40 830z" fill="{c["bur"][1]}"/><path d="M-40 806Q34 796 70 768Q120 780 190 777Q240 778 273 766Q272 780 246 783Q180 790 120 785Q60 790 -40 830z" fill="{c["bur"][0]}"/><path d="M84 726Q98 700 124 696Q152 685 184 690" fill="none" stroke="{c["bur"][2]}" stroke-width="2.2" stroke-linecap="round" opacity=".7"/>'
    o+=f'<path d="M104 780Q118 762 180 763Q240 762 260 779Q180 788 104 780z" fill="#b98d3e"/>'+''.join(f'<path d="M{x} {776+(x%4)}q{(x*7)%20-10} -7 {(x*13)%34-17} -{4+x%6}" stroke="{["#e6c169","#caa04c"][x%2]}" stroke-width="1.7" fill="none" stroke-linecap="round"/>' for x in range(108,258,5))+'</g>'
    fo,fd,fl='#e2763a','#b5501f','#fff0dc'
    o+=f'<g transform="translate({fx+4} {fy-1})"><path d="M-50 20C-54 -12 -24 -33 10 -32C44 -31 62 -8 58 16C54 32 -40 36 -50 20z" fill="{fo}"/><path d="M52 -10C70 14 46 41 2 40C-20 40 -40 38 -50 28C-32 27 -22 19 -4 18C18 17 38 12 42 -4z" fill="{fd}" transform="translate(0 -4)"/><path d="M52 -10C70 14 46 41 2 40C-20 40 -40 38 -50 28C-32 27 -22 19 -4 18C18 17 38 12 42 -4z" fill="{fo}"/><path d="M-50 28C-40 38 -24 40 -8 40L-12 35L-5 32L-12 27L-6 18.200C-22 20 -34 27 -50 28z" fill="{fl}"/><g transform="translate(-26 2) rotate(-10)"><path d="M4 16C-6 14 -18 6 -18 -5C-18 -14 -8 -18 4 -18C18 -18 28 -14 27 -4C26 7 14 15 4 16z" fill="{fd}"/><path d="M-18 -9L-20 -31L-4 -18zM18 -9L20 -31L4 -18z" fill="{fo}"/><path d="M-15.500 -14L-17 -25L-8 -18zM15.500 -14L17 -25L8 -18z" fill="#4b2113"/><path d="M0 15C-9 13 -21 5 -21 -6C-21 -15 -12 -19 0 -19C12 -19 21 -15 21 -6C21 5 9 13 0 15z" fill="{fo}"/><path d="M0 15C-9 13 -21 5 -21 -5C-14 -5 -5 -1 0 7C5 -1 14 -5 21 -5C21 5 9 13 0 15z" fill="{fl}"/><path d="M-13 -5q4 4.500 8 1M13 -5q-4 4.500 -8 1" stroke="#34180d" stroke-width="1.900" fill="none" stroke-linecap="round"/><ellipse cy="13" rx="3.600" ry="2.800" fill="#34180d"/></g></g>'
    wx,wy=fx+62,fy-46
    o+=f'<ellipse cx="{wx}" cy="{wy}" rx="7" ry="4" fill="{c["bur"][1]}"/><path d="M{wx} {wy}q-1 11 6 13t6 11" fill="none" stroke="#dd8d80" stroke-width="5.500" stroke-linecap="round"/><path d="M{wx+2} {wy+9}l4 -2M{wx+7} {wy+16}l4.500 -2" stroke="#b9675d" stroke-width="1"/><circle cx="{wx+13}" cy="{wy+23}" r=".9" fill="#33201c"/>'
    return o

BUTTERFLY='<path d="M0 0C-16 -18 -20 -2 -12 2C-18 6 -10 14 0 2z" fill="#ff9d5c"/><path d="M0 0C16 -18 20 -2 12 2C18 6 10 14 0 2z" fill="#ffd08a"/><path d="M0 -6v13" stroke="#33251c" stroke-width="2" stroke-linecap="round"/>'
CLOUD='<path d="M-44 12q-14 -1 -13 -12q2 -11 15 -9q4 -20 24 -18q14 2 18 14q16 -9 24 5q16 -3 18 10q0 10 -13 10z" fill="#fff" opacity=".95"/><path d="M-50 8q30 8 88 1q-3 4 -10 3h-73q-4 0 -5 -4z" fill="#a9cfe0" opacity=".55"/>'
def house(c, night):
    x = y = 0
    win = '#ffd76a' if night else '#5b4a3c'
    return f'<g transform="translate({x} {y-1:.0f})"><path d="M15 -34q-6 -9 2 -15q8 -7 1 -16" fill="none" stroke="#fff" stroke-width="5" stroke-linecap="round" opacity=".45"/><rect x="11" y="-32" width="6" height="13" fill="{c["roof"][1]}"/><path d="M-19 -15h38v18h-38z" fill="{c["wall"]}"/><path d="M-25 -13L-13 -31H13L25 -13z" fill="{c["roof"][0]}"/><rect x="-13" y="-9" width="8" height="7" fill="{win}"/><rect x="5" y="-9" width="8" height="7" fill="{win}"/><path d="M-3.5 3v-9q3.5 -4 7 0v9z" fill="{c["roof"][1]}"/></g>'

def snail(c):
    return f'<g transform="translate(1261 398) matrix(0 1 1 0 0 0)"><path d="M21 -20l5 -7M17 -21l0 -8" stroke="{c["snail"][0]}" stroke-width="1.700" stroke-linecap="round"/><circle cx="26.500" cy="-27.500" r="1.800" fill="{c["ink"]}"/><circle cx="17" cy="-29.500" r="1.800" fill="{c["ink"]}"/><path d="M-27 0C-18 -5 -6 -8 7 -7C12 -7 11 -13 13 -18C15 -24 25 -24 25 -16C25 -8 23 0 15 0z" fill="{c["snail"][0]}"/><circle cx="-3" cy="-15" r="12" fill="{c["snail"][1]}"/><path d="M-3 -15m0 -8a8 8 0 1 0 8 8a5.500 5.500 0 1 0 -10 3a3 3 0 1 0 3 -4" fill="none" stroke="{c["snail"][2]}" stroke-width="2.200" stroke-linecap="round"/></g>'

def bee():
    c = dict(trail='none')
    x = y = 0
    return f'<path d="M{x+15} {y-7}c22 -8 34 -34 16 -38c-16 -2 -14 22 6 20c22 -2 34 -16 44 -34" fill="none" stroke="{c["trail"]}" stroke-width="1.7" stroke-dasharray=".5 6" stroke-linecap="round"/><g transform="translate({x} {y}) rotate(-28)"><path d="M8 0l5 -1.6v3.2z" fill="#2d2118"/><ellipse cx="1" cy="-10" rx="5.4" ry="9.5" fill="#fff" opacity=".82" transform="rotate(-24 1 -4)"/><ellipse cx="4" cy="-10" rx="5" ry="9" fill="#e4f5ff" opacity=".9" transform="rotate(20 4 -4)"/><ellipse rx="11.5" ry="8" fill="#ffc22e"/><path d="M-1.5 -7.9q2.6 8 0 15.8M4.5 -7.3q2.4 7.4 0 14.6" stroke="#2d2118" stroke-width="3.2" fill="none"/><circle cx="-10" cy="-1" r="5.4" fill="#2d2118"/><circle cx="-12" cy="-2" r="1.4" fill="#fff"/><path d="M-12 -5q-3 -5 -6 -5M-10 -6q0 -5 -3 -7" stroke="#2d2118" stroke-width="1.2" fill="none"/></g>'

def wave(x, *terms):
    """A sum of sines that repeats every 1280 points, so the strips tile."""
    return sum(a * sin(2 * pi * k * x / 1280 + p) for a, k, p in terms)

def hills(c, night):
    r = random.Random(11)
    fs = [lambda x: 138 + wave(x, (19, 1, 1), (8, 3, .4)),
          lambda x: 160 + wave(x, (13, 1, 3.4), (6, 4, 1)),
          lambda x: 184 + wave(x, (8, 1, .6), (3, 4, 2))]
    o = ''
    for k, f in enumerate(fs):
        o += '<path d="M-10 240L' + 'L'.join(f'{x} {f(x):.1f}' for x in range(-10, 1300, 10)) + f'L1290 240z" fill="{c["hill"][k]}"/>'
        if k < 2:
            for _ in range(15 if k == 0 else 11):
                gx = r.uniform(0, 1280)
                for _ in range(r.randint(3, 7)):
                    x = gx + r.uniform(-24, 24); y = f(x); q = r.uniform(5, 9) * (1 + k * .45); pine = r.random() < .45
                    for x in (x - 1280, x, x + 1280):
                        if pine: o += f'<path d="M{x:.1f} {y-q*3:.1f}l{q*.8:.1f} {q*3.2:.1f}h{-q*1.6:.1f}z" fill="{c["wood"][k]}"/>'
                        else: o += f'<ellipse cx="{x:.1f}" cy="{y-q*.8:.1f}" rx="{q:.1f}" ry="{q*1.1:.1f}" fill="{c["wood"][k]}"/>'
        if k == 1:
            if night: o += ''.join(f'<circle cx="1124" cy="{fs[1](1124)-7:.0f}" r="{q}" fill="#ffd27a" opacity=".07"/>' for q in (14, 20, 27, 35))
            o += f'<g transform="translate(1124 {fs[1](1124):.0f})">{house(c, night)}</g>'
    o += blades(r, 420, lambda x: GY + 3, 8, 22, c['grass'][:3], 6, 1274)
    for _ in range(58):
        x = r.uniform(4, 1276); h = r.uniform(9, 20)
        o += f'<path d="M{x:.0f} {GY}v{-h:.0f}" stroke="{c["stem"]}"/><circle cx="{x:.0f}" cy="{GY-h:.0f}" r="2" fill="{r.choice(["#ffffff", "#ffe88a"])}" opacity=".9"/>'
    return o

def turf(c):
    r = random.Random(3); o = ''
    lo = [(x, 229 + r.uniform(-2.5, 4.5) + wave(x, (2, 6, 0))) for x in range(0, 1280, 10)]
    lo = [(-10, lo[-1][1])] + lo + [(1280, lo[0][1]), (1290, lo[1][1])]
    for x in range(20, 1270, 37):
        l = r.uniform(5, 12); xx = x + r.uniform(-9, 9)
        o += f'<path d="M{xx:.0f} 227q{r.uniform(-5, 5):.1f} {l*.6:.1f} {r.uniform(-4, 4):.1f} {l:.1f}" stroke="{c["turf"][1]}" stroke-width="1.3" fill="none" stroke-linecap="round"/>'
    for dy, col in ((3, c['turf'][1]), (-2, c['turf'][0])):
        o += f'<path d="M-10 {GY-7}L1290 {GY-7}' + ''.join(f'L{x} {y+dy:.1f}' for x, y in lo[::-1]) + f'z" fill="{col}" stroke="{col}" stroke-width="2" stroke-linejoin="round"/>'
    return o + blades(r, 620, lambda x: 224 + (x % 9) * .4, 7, 17, c['grass'], 5, 1275)

def leaf(c, l, w, k):
    return f'<path d="{petal(l, w)}" fill="{c["leaf"][k]}"/><path d="M0 -1V{-l*.8:.1f}" stroke="{c["stem"]}" stroke-width=".9" opacity=".7"/>'

def sprites():
    """Name, bounds (left, top, right, bottom) around the origin, drawing."""
    c = DAY
    species = ['daisy', 'cosmos', 'sunflower', 'poppy', 'bluebell', 'lupin', 'tulip']
    out = []
    for k, state in enumerate(('BUD', 'OPEN')):
        for sp in species: out.append((f'HEADS_{state}', (-32, -58, 32, 28), head(sp, k, c)))
    for k, state in enumerate(('BUD', 'OPEN')):
        for sp in species + ['dead']:
            out.append((f'ICONS_{state}', (-14, -14, 14, 14), icon(sp, k, c).replace('<svg ', '<svg x="-14" y="-14" ', 1)))
    for name, l, w in (('LEAF', 24, 7.5), ('STRAP', 34, 4.4), ('SMALL_LEAF', 11, 3.8)):
        for k in (0, 1): out.append((name, (-9, -l - 1, 9, 2), leaf(c, l, w, k)))
    out.append(('PALM', (-13, -13, 13, 13), ''.join(f'<g transform="rotate({-96 + q*32})">{leaf(c, 11, 2.5, q % 2)}</g>' for q in range(7))))
    for f in c['fall']: out.append(('FALLEN', (-10, -7, 10, 7), f'<path d="M-7 0Q0 -6.5 8 0Q0 6 -7 0z" fill="{f}"/><path d="M-9 0H6" stroke="#0003" stroke-width=".9"/>'))
    out.append(('WILTED', (-26, -68, 42, 6), f'<path d="M0 3C-9 -30 -8 -62 10 -62C23 -62 25 -50 25 -42" fill="none" stroke="{c["dead"]}" stroke-width="3.6" stroke-linecap="round"/><path d="M-5 -24q-14 -2 -17 13q11 2 17 -13zM-6 -38q12 2 11 15q-9 -4 -11 -15z" fill="{c["fall"][2]}"/><g transform="translate(25 -42)">{head("dead", 1, c)}</g>'))
    b = c['bark']
    out.append(('STUMP', (-24, -32, 25, 10), f'<path d="M-19 7q8 -8 7 -30h25q-1 22 8 30z" fill="{b[0]}"/><path d="M-19 7q8 -8 7 -30h7q1 20 -4 30z" fill="{b[1]}"/><ellipse cx=".5" cy="-23" rx="12.5" ry="4.5" fill="#efd09a"/><ellipse cx=".5" cy="-23" rx="7.5" ry="2.5" fill="none" stroke="#a87a45"/><ellipse cx=".5" cy="-23" rx="3" ry="1" fill="none" stroke="#a87a45"/>'))
    out.append(('BEE', (-22, -22, 20, 18), bee()))
    out.append(('BUTTERFLY', (-22, -18, 22, 18), BUTTERFLY))
    out.append(('SNAIL', (-32, -30, 3, 30), re.sub(r'translate\(1261 398\) ', '', snail(c)).replace(c['ink'], '#2b1c14')))
    out.append(('CLOUD', (-60, -30, 54, 16), CLOUD))
    out.append(('SUN', (-27, -27, 27, 27), '<circle r="25" fill="#fff3b8"/>'))
    out.append(('MOON', (-29, -29, 29, 29), '<circle r="27" fill="#fbf0cc"/><circle cx="-9" cy="-7" r="5" fill="#e6d7a8"/><circle cx="8" cy="7" r="7" fill="#e9dbb0"/><circle cx="9" cy="-12" r="3" fill="#e6d7a8"/>'))
    return out

SHEET = (620, 330)
SCENERY = (640, 656)

def place(x, y, w, h, vx, vy, body):
    return f'<svg x="{x}" y="{y}" width="{w}" height="{h}" viewBox="{vx} {vy} {w} {h}" overflow="hidden">{body}</svg>'

def scenery(c, night):
    """The strips are cut in two, so that the image fits every graphics card."""
    h, t = hills(c, night), turf(c)
    return (place(0, 0, 640, 152, 0, 80, h) + place(0, 156, 640, 152, 640, 80, h) + place(0, 312, 640, 50, 0, 196, t)
            + place(0, 366, 640, 50, 640, 196, t) + place(0, 420, 300, 236, 0, 0, tree(c, night)) + place(310, 420, 290, 122, 0, 678, burrow(c)))

def pack(items):
    x = y = shelf = 0; body = ''; table = {}
    for name, (l, t, rt, b), art in items:
        w, h = math.ceil(rt - l), math.ceil(b - t)
        if x + w > SHEET[0]: x, y, shelf = 0, y + shelf + 4, 0
        assert y + h <= SHEET[1], name
        body += place(x, y, w, h, l, t, art)
        table.setdefault(name, []).append(f'Sprite::new({x}.0, {y}.0, {w}.0, {h}.0, {-l}.0, {-t}.0)')
        x += w + 4; shelf = max(shelf, h)
    rust = '//! Where each sprite is in `sprites.png`. Written by `tools/garden_art.py`.\n\nuse super::art::Sprite;\n\n'
    rust += f'pub const SHEET: [f32; 2] = [{SHEET[0]}.0, {SHEET[1]}.0];\n'
    for name, v in table.items():
        rust += f'pub const {name}: Sprite = {v[0]};\n' if len(v) == 1 else f'pub const {name}: [Sprite; {len(v)}] = [{", ".join(v)}];\n'
    return body, rust

def bake(browser, size, body, target):
    with tempfile.TemporaryDirectory() as d:
        page = os.path.join(d, 'page.html')
        open(page, 'w').write(f'<!doctype html><style>*{{margin:0}}svg{{display:block}}</style><svg width="{size[0]}" height="{size[1]}">{body}</svg>')
        subprocess.run([browser, '--no-sandbox', '--hide-scrollbars', '--default-background-color=00000000', '--force-device-scale-factor=2',
                        f'--window-size={size[0]},{size[1]}', f'--user-data-dir={d}/profile', f'--screenshot={target}', f'file://{page}'],
                       check=True, stderr=subprocess.DEVNULL, timeout=60)

if __name__ == '__main__':
    root = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..')
    found = sys.argv[1:] or sorted(glob.glob(os.path.expanduser('~/.cache/ms-playwright/chromium_headless_shell-*/*/*shell*')))
    if not found: sys.exit('Pass the path of a headless Chromium.')
    out = os.path.join(os.path.abspath(root), 'assets/garden')
    body, rust = pack(sprites())
    open(os.path.join(root, 'src/garden/sprites.rs'), 'w').write(rust)
    bake(found[-1], SHEET, body, f'{out}/sprites.png')
    bake(found[-1], SCENERY, scenery(DAY, 0), f'{out}/day.png')
    bake(found[-1], SCENERY, scenery(NIGHT, 1), f'{out}/night.png')
