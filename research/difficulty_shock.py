# Réaction de la difficulté actuelle (LWMA-1, N=60, T=60 s, plafond 6T) et d'ASERT à un choc de
# hashrate. Modèle simplifié, 12 tirages par cas : python3 research/difficulty_shock.py (~1 min).
import random, statistics as S
from multiprocessing import Pool
T=60;N=60;K=N*(N+1)*T/2
U=2**32
def lwma(ts,ds):
    # moyenne des cibles = moyenne des 1/D
    w=0;p=ts[-N-1]
    inv=0
    for j in range(N):
        t=max(ts[-N+j],p+1); w+=min(t-p,6*T)*(j+1); p=t; inv+=1/ds[-N+j]
    return max(1.0,1/((inv/N)*max(w,1)/K))
def run(a):
    algo,H0,events,end,seed=a
    r=random.Random(seed); D0=H0*T/U
    ts=[-60*(N+20)+60*i for i in range(N+20)]; ds=[D0]*len(ts); now=ts[-1]*1.0
    base=(ts[-1],len(ts)); out=[]
    def h(t):
        v=H0
        for (s,x) in events:
            if t>=s: v=x
        return v
    n=0
    while now<end and n<60000:
        if algo=='lwma': D=lwma(ts,ds)
        else: D=max(1.0,D0*2**(-((ts[-1]-base[0])-T*(len(ts)-base[1]))/algo))
        e=r.expovariate(1)   # travail à fournir, le débit peut changer en route
        t=now
        while True:
            cur=h(t); nxt=min([s for s,_ in events if s>t],default=1e18)
            dt=e*D*U/cur
            if t+dt<=nxt: t+=dt;break
            e-=(nxt-t)*cur/(D*U); t=nxt
        now=t; mtp=sorted(ts[-11:])[5]; ts.append(max(int(now),mtp+1)); ds.append(D); out.append((now,D)); n+=1
    return out
H=1.1e12
sc={
 'ASIC 200 TH/s arrive (reste)':([(3600,H+200e12)],4*3600),
 'ASIC 200 TH/s 1 h puis part':([(3600,H+200e12),(7200,H)],30*86400),
 'Ferme 20 PH/s 1 h puis part':([(3600,H+20e15),(7200,H)],400*86400),
 'Départ de 99 % du hashrate':([(3600,H/100)],200*86400),
}
if __name__=='__main__':
    with Pool(6) as P:
        for name,(ev,end) in sc.items():
            for algo in ('lwma',3600,6*3600):
                R=P.map(run,[(algo,H,ev,end,s) for s in range(12)])
                ho=[sum(1 for t,_ in o if 3600<=t<7200) for o in R]
                last=ev[-1][0]
                target=(dict(ev)[last])*T/U
                rec=[];gap=[]
                for o in R:
                    after=[(t,d) for t,d in o if t>=last]
                    x=next((t for t,d in after if d<=1.5*target and d>=target/1.5),None)
                    rec.append((x-last)/3600 if x else float('nan'))
                    tt=[last]+[t for t,_ in after]; gap.append(max(b-a for a,b in zip(tt,tt[1:]))/3600 if len(tt)>1 else (end-last)/3600)
                print(f"{name:32s} {('LWMA' if algo=='lwma' else 'ASERT %dh'%(algo//3600)):9s} blocs dans l'heure du choc {S.median(ho):7.0f}  retour ±50% {S.median(rec):8.1f} h  plus long trou {S.median(gap):8.1f} h",flush=True)
