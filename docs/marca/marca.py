"""Desenha a marca da Mesinha e grava os SVG. Uso: python marca.py <pasta>"""
import math,sys,pathlib
ROXO,LILAS,TINTA,PAPEL='#5b2bff','#b7a2ff','#0b0b0c','#fafafa'
r=lambda v:f'{v:.2f}'.rstrip('0').rstrip('.')
def simbolo(meia=43,alto=18.5,topo=9,saia=7.5,perna=11,altura=44,vao=5,canto=9,pe=2.5,quina=0,aba=6):
    """Mesa vista de quina, em caixa 100x100: tampo e duas laterais em arco (juntas, um m dobrado)."""
    k=alto/meia; cy=topo+alto
    # tampo: losango de cantos redondos (curva quadratica em cada ponta)
    P=[(50,topo),(50+meia,cy),(50,cy+alto),(50-meia,cy)]; o=[]
    for i,(x,y) in enumerate(P):
        vs=[P[i-1],P[(i+1)%4]]; n=[]
        for vx,vy in vs:
            l=math.hypot(vx-x,vy-y); n.append((x+(vx-x)*canto/l,y+(vy-y)*canto/l))
        o.append(f"{'M' if not i else 'L'}{r(n[0][0])} {r(n[0][1])}Q{r(x)} {r(y)} {r(n[1][0])} {r(n[1][1])}")
    tampo=''.join(o)+'Z'
    # lateral em coordenadas proprias (u ao longo da borda, v para baixo), depois inclinada
    U=meia-aba; f=perna/2-quina; R=(U-perna-f)/2
    def lado(sinal):
        X=lambda u:r(50+sinal*(U-u)); Y=lambda u,v:r(cy+alto+vao+v-(U-u)*k)
        q=lambda u,v:f'{X(u)} {Y(u,v)}'
        c=R*.5523
        return (f'M{q(0,0)}L{q(U-quina,0)}L{q(U-quina,altura)}L{q(U-quina-f,altura)}L{q(U-quina-f,saia+R)}'
          f'C{q(U-quina-f,saia+R-c)} {q(perna+R+c-quina,saia)} {q(perna+R-quina,saia)}C{q(perna+R-c,saia)} {q(perna,saia+R-c)} {q(perna,saia+R)}'
          f'L{q(perna,altura-pe)}Q{q(perna,altura)} {q(perna-pe,altura)}L{q(pe,altura)}Q{q(0,altura)} {q(0,altura-pe)}Z')
    return tampo,lado(-1),lado(1)
GRANDE=simbolo(); PEQUENO=simbolo(meia=46,alto=17,topo=8,saia=6,perna=13,altura=46,vao=6,canto=6,aba=5)

def sim(c,p=False):
    return ''.join(f'<path fill="{k}" d="{d}"/>' for k,d in zip(c,PEQUENO if p else GRANDE))
NO_ESCURO=(PAPEL,LILAS,'#7c55ff'); NO_CLARO=(ROXO,'#9d84ff','#3d14cf'); NO_ROXO=('#ffffff','#d3c6ff','#a287ff'); PRETO=('#000',)*3; BRANCO=('#ffffff','#ffffffd9','#ffffffa6')
# letras: linha de centro, traco 20, altura do x de 0 a 100, base em 100
L={'m':(116,'M-13 10H129M0 10V90M58 10V90M116 10V90M0 34A24 24 0 0 1 24 10H34A24 24 0 0 1 58 34A24 24 0 0 1 82 10H92A24 24 0 0 1 116 34'),
 'e':(64,'M0 50H64V36A26 26 0 0 0 38 10H26A26 26 0 0 0 0 36V64A26 26 0 0 0 26 90H56'),
 's':(56,'M52 10H20A20 20 0 0 0 20 50H36A20 20 0 0 1 36 90H4'),
 'i':(0,'M0 10V90'),
 'n':(62,'M0 90V36A26 26 0 0 1 26 10H36A26 26 0 0 1 62 36V90'),
 'h':(62,'M0 -38V90M0 36A26 26 0 0 1 26 10H36A26 26 0 0 1 62 36V90'),
 'a':(60,'M6 10H34A26 26 0 0 1 60 36V90M60 50H20A20 20 0 0 0 20 90H60')}
VAO={'me':30,'es':17,'si':20,'in':25,'nh':25,'ha':18}
def letras():
    x=23;o=[];pingo=''
    w='mesinha'
    for k,c in enumerate(w):
        larg,d=L[c]; o.append((x,d))
        if c=='i': pingo=(x-9,x+9)
        if k<6: x+=larg+20+VAO[c+w[k+1]]
    return o,pingo,x+60+10
def nome(f,t):
    o,p,w=letras(); return ''.join(f'<path transform="translate({r(x)})" d="{d}"/>' for x,d in o).join([f'<g fill="none" stroke="{f}" stroke-width="20" stroke-linecap="round" stroke-linejoin="round">','</g>'])+f'<path fill="none" stroke="{t}" stroke-width="20" stroke-linecap="round" d="M{r(p[0])} -27H{r(p[1])}"/>',w
def svg(vb,dentro,titulo='Mesinha'): return f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="{vb}" role="img" aria-label="{titulo}">{dentro}</svg>\n'
def horizontal(c,f,t):
    n,w=nome(f,t); e=1.72     # simbolo: do alto do h ate a base
    return svg(f'0 -48 {r(86*e+32+w)} 148',f'<g transform="translate({r(-7*e)} {r(-48-9*e+2)}) scale({e})">{sim(c)}</g><g transform="translate({r(86*e+32)})">{n}</g>')
def icone(p=False):
    e=.74 if not p else .88
    return svg('0 0 100 100',f'<rect width="100" height="100" rx="23" fill="{ROXO}"/><g transform="translate({r(50-50*e)} {r(50-54*e)}) scale({e})">{sim(NO_ROXO,p)}</g>')
def entrada():
    """Marca branca com cada letra solta, para a entrada animada do app."""
    o,p,w=letras(); e=1.72; x0=86*e+32
    pecas=[f'<g class="l" style="--n:0"><g transform="translate({r(-7*e)} {r(-48-9*e+2)}) scale({e})">{sim(BRANCO)}</g></g>']
    for i,(x,d) in enumerate(o):
        pingo=f'<path transform="translate({r(x0)})" d="M{r(p[0])} -27H{r(p[1])}"/>' if i==3 else ''
        pecas.append(f'<g class="l" style="--n:{i+1}" fill="none" stroke="#fff" stroke-width="20" stroke-linecap="round" stroke-linejoin="round"><path transform="translate({r(x0+x)})" d="{d}"/>{pingo}</g>')
    return svg(f'0 -48 {r(x0+w)} 148',''.join(pecas))
if __name__=='__main__':
    D=pathlib.Path(sys.argv[1]);D.mkdir(parents=True,exist_ok=True);G=lambda n,s:(D/n).write_text(s,encoding='utf-8',newline='\n')
    n,w=nome(PAPEL,LILAS);n2,_=nome(TINTA,ROXO)
    G('simbolo-escuro.svg',svg('0 0 100 100',sim(NO_ESCURO)));G('simbolo-claro.svg',svg('0 0 100 100',sim(NO_CLARO)))
    G('simbolo-uma-cor.svg',svg('0 0 100 100',sim(PRETO)));G('icone.svg',icone());G('icone-pequeno.svg',icone(True))
    G('logotipo-escuro.svg',svg(f'0 -48 {r(w)} 148',n));G('logotipo-claro.svg',svg(f'0 -48 {r(w)} 148',n2))
    G('marca-escuro.svg',horizontal(NO_ESCURO,PAPEL,LILAS));G('marca-claro.svg',horizontal(NO_CLARO,TINTA,ROXO));G('marca-branca.svg',horizontal(BRANCO,'#fff','#fff'));G('marca-uma-cor.svg',horizontal(PRETO,'#000','#000'))
    # guia num arquivo so, que abre com dois cliques
    from urllib.parse import quote
    g=(D/'guia.modelo.html').read_text(encoding='utf-8') if (D/'guia.modelo.html').exists() else ''
    for f in sorted(D.glob('*.svg'),key=lambda f:-len(f.name)):
        for a in ('"',"'"): g=g.replace(a+f.name+a,a+'data:image/svg+xml,'+quote(f.read_text(encoding='utf-8').strip())+a)
    if g: G('guia.html',g)
