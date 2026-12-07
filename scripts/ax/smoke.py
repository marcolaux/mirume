import subprocess, re, sys, time
# Nudges every slider of the named Edit-panel sections up three steps and back
# in the running Debug app, through the accessibility tree, and reports the
# values. Text only: no pointer, no keys, no screenshots.
#   swiftc -O scripts/ax/ax.swift -o /path/in/scratchpad/ax
#   AX=/path/in/scratchpad/ax python3 scripts/ax/smoke.py "Struktur" "Tonung"
# Section names are as the panel shows them (German on this machine). The
# viewer must be open on a test copy with the right tab selected. Elements are
# looked up by section and label before every action: index paths shift when
# a section becomes modified.
import os
AX=os.environ.get("AX","ax")
LOG = os.path.expanduser("~/Library/Logs/Mirume Debug-trace.log")
def dump(path="r.0.0.10",depth=6):
    return subprocess.run([AX,"dump",str(depth),path],capture_output=True,text=True).stdout.splitlines()
def act(path,a): subprocess.run([AX,"press",path,a],capture_output=True,text=True)
def fields(lines):
    out={}
    for l in lines:
        m=re.match(r'\s*(\S+) TextField d="([^"]*)" v="([^"]*)"',l)
        if m: out[m.group(1)]=(m.group(2),m.group(3))
    return out
def sliders(lines):
    out=[]; section=""
    for i,l in enumerate(lines):
        m=re.match(r'\s*(\S+) Button d="([^"]*)" v="(Ausgeklappt|Eingeklappt)"',l)
        if m: section=m.group(2)+("" if m.group(3)=="Ausgeklappt" else " (collapsed)")
        m=re.match(r'\s*(\S+) Unknown d="([^"]*)".*\[Increment,Decrement\]',l)
        if m:
            nxt=re.match(r'\s*(\S+) TextField d="([^"]*)" v="([^"]*)"',lines[i+1]) if i+1<len(lines) else None
            out.append((section,m.group(1),m.group(2),nxt.group(1) if nxt else None))
    return out
def logsize():
    return sum(1 for _ in open(LOG,errors='ignore'))
want=sys.argv[1:]  # section names to test
def find(section,label,n):
    k=0
    for sec,path,lab,field in sliders(dump()):
        if sec==section and lab==label:
            if k==n: return path,field
            k+=1
    return None,None
def value(section,label,n):
    lines=dump(); path,field=None,None; k=0
    for sec,pth,lab,fld in sliders(lines):
        if sec==section and lab==label:
            if k==n: field=fld
            k+=1
    return fields(lines).get(field,(None,None))[1]
start=logsize()
seen={}
targets=[]
for section,path,label,field in sliders(dump()):
    if want and not any(w in section for w in want): continue
    n=seen.get((section,label),0); seen[(section,label)]=n+1
    targets.append((section,label,n))
for section,label,n in targets:
    before=value(section,label,n)
    for _ in range(3):
        path,_f=find(section,label,n)
        if path: act(path,"AXIncrement")
    time.sleep(1.5)
    mid=value(section,label,n)
    for _ in range(3):
        path,_f=find(section,label,n)
        if path: act(path,"AXDecrement")
    time.sleep(0.8)
    after=value(section,label,n)
    ok = (mid!=before) and (after==before)
    print(f"{'OK ' if ok else 'BAD'} {section} / {label}: {before} -> {mid} -> {after}")
new=open(LOG,errors='ignore').read().splitlines()[start:]
bad=[l for l in new if re.search(r'error|fail|crash|fatal',l,re.I)]
dev=[l for l in new if 'develop' in l]
print("trace lines",len(new),"suspicious",len(bad)); print("\n".join(bad[:10]))
ms=[float(m.group(1)) for l in dev for m in [re.search(r'scale=\S+ ms=(\d+(?:\.\d+)?)',l)] if m]
if ms: print("develop ms: n=%d median %.0f max %.0f"%(len(ms),sorted(ms)[len(ms)//2],max(ms)))
print("\n".join(dev[-3:]))
