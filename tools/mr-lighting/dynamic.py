"""Generate MR02 camera ray variants in an isolated output folder.

Build assemble.cpp locally as assemble.exe, put dxc on PATH and run
python dynamic.py /path/to/light-src from that folder. Only the lights
directory is required at runtime. The 28-byte key distinguishes this ABI
from the previous 24-byte fixed-profile variants.
"""
from pathlib import Path
import re, subprocess, struct

if not __debug__:
    raise RuntimeError('Validation requires Python without -O')

def analyze(t):
    refs={}
    out=[]
    for line in t.splitlines():
        m=re.match(r'  (%\d+) = (.*?)(?:  ;.*)?$',line)
        if not m: continue
        v,e=m.groups()
        args=re.findall(r'%\d+',e)
        if 'loadInput.f32(i32 4, i32 0, i32 0, i8 ' in e:
            refs[v]=(int(e.split('i8 ')[1][0]),'raw')
        if len(args)==1 and args[0] in refs:
            axis,stage=refs[args[0]]
            if stage=='raw' and e.startswith('fptoui float'):refs[v]=(axis,'i')
            if stage=='i' and e.startswith('uitofp i32'):refs[v]=(axis,'f')
            if stage=='f' and e.startswith('fadd ') and '5.000000e-01' in e:refs[v]=(axis,'center')
        for a in set(args):
            if a in refs and refs[a][1]=='center':
                if e.endswith(f'{a}, {a}') or re.match(r'fmul fast float %\d+, %\d+$',e): out.append((refs[a][0],a,line))
    return out

def apply_axis(t,axis,center,line):
    # Packed position is still required for G-buffer and screen-space reads.
    # Clone the centered coordinate only on the NDC reconstruction branch.
    v,e=line.strip().split(' = ')
    split=e.startswith("fmul")
    if split:
        user=next(l for l in t.splitlines() if f'@dx.op.tertiary.f32(i32 46, float {v}, float ' in l and '2.000000e+00' in l)
    elif axis==1:
        assert f'fsub float -0.000000e+00, {v}\n' in t
    else:
        assert f'@dx.op.tertiary.f32(i32 46, float {v},' in t
    p=f'%cam{axis}'
    block=f"""  {p}Data = extractvalue %dx.types.CBufRet.i32 %camMap, {axis}
  {p}ScaleBits = extractvalue %dx.types.CBufRet.i32 %camMap, {axis+2}
  {p}Scale = bitcast i32 {p}ScaleBits to float
  {p}LeftI = and i32 {p}Data, 8191
  {p}RightTmp = lshr i32 {p}Data, 13
  {p}RightI = and i32 {p}RightTmp, 8191
  {p}RateI = lshr i32 {p}Data, 26
  {p}Left = uitofp i32 {p}LeftI to float
  {p}Right = uitofp i32 {p}RightI to float
  {p}Rate = uitofp i32 {p}RateI to float
  {p}K = fdiv float 4.000000e+00, {p}Rate
  {p}Extra = fsub float {p}K, 1.000000e+00
  {p}Before = fcmp olt float {center}, {p}Left
  {p}After = fcmp ogt float {center}, {p}Right
  {p}First = select i1 {p}Before, float {center}, float {p}Left
  {p}LastRaw = fsub float {center}, {p}Right
  {p}Last = select i1 {p}After, float {p}LastRaw, float 0.000000e+00
  {p}Sides = fadd float {p}First, {p}Last
  {p}Delta = fmul float {p}Sides, {p}Extra
  {p}Logical = fadd float {center}, {p}Delta
  {p}Mapped = fmul float {p}Logical, {p}Scale
"""
    new=re.sub(center+r'\b',p+'Mapped',line)
    if split:
        new=new.replace(v+' =',p+'UV =')
        t=t.replace(user,user.replace(v+',',p+'UV,'))
        new+='\n'+line
    return t.replace(line+'\n',block+new+'\n')

def generate(path):
    t=subprocess.check_output(['dxc','-dumpbin',str(path)]).decode().replace('\r','')
    # Validate the complete CB0 access pattern before claiming dwords 0-3.
    assert '%2 = call %dx.types.Handle @dx.op.annotateHandle' in t
    assert re.search(r'^  %1 = .*createHandleFromBinding.*ResBind \{ i32 0, i32 0, i32 0, i8 2 \}',t,re.M)
    assert re.search(r'^  %3 = .*cbufferLoadLegacy.i32.*Handle %2, i32 3\)',t,re.M)
    assert '%4 = extractvalue %dx.types.CBufRet.i32 %3, 3' in t
    regs=re.findall(r'cbufferLoadLegacy.i32\(i32 59, %dx.types.Handle %2, i32 (.*?)\)',t)
    assert [re.search('  '+n+' = (.+)',t)[1] if n.startswith('%') else n for n in regs]==['3','add i32 2, %4','add i32 4, %4']
    coords=analyze(t)
    t=t.replace('  %3 = call %dx.types.CBufRet.i32','  %camMap = call %dx.types.CBufRet.i32 @dx.op.cbufferLoadLegacy.i32(i32 59, %dx.types.Handle %2, i32 0)\n  %3 = call %dx.types.CBufRet.i32',1)
    for i in range(2):
        t=apply_axis(t,*next(c for c in coords if c[0]==i))
    asm=Path('asm')/path.with_suffix('.asm').name
    asm.write_text(t)
    out=Path('lights')/path.name
    out.with_suffix('.key').unlink(missing_ok=True)
    subprocess.run(['./assemble.exe',str(asm),str(out)],check=True)
    src=path.read_bytes()
    out.with_suffix('.key').write_bytes(src[:20]+struct.pack('<I',len(src))+b'MR02')
    return 1

if __name__=='__main__':
    import concurrent.futures,sys
    Path('lights').mkdir(exist_ok=True)
    Path('asm').mkdir(exist_ok=True)
    with concurrent.futures.ThreadPoolExecutor(5) as pool:
        print('Validated variants:',sum(pool.map(generate,Path(sys.argv[1]).glob('*.dxil'))))

