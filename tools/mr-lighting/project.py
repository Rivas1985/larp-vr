from pathlib import Path
import re,subprocess,struct,concurrent.futures,collections
def fp(x):
    return '0x'+struct.pack('>d',struct.unpack('f',struct.pack('f',x))[0]).hex().upper()
def project(path):
    ir=path.with_suffix('.ll')
    (Path('light-variants')/path.with_suffix('.key').name).unlink(missing_ok=True)
    ir.write_bytes(subprocess.check_output(['dxc','-dumpbin',str(path)]))
    txt=ir.read_text()
    # Only follow SV_Position.x through truncation, 0.5 texel centering,
    # doubling, then the viewport reciprocal multiply with -1 bias.
    refs={}
    reciprocal={}
    for line in txt.splitlines():
        m=re.match(r'  (%\d+) = (.*?)(?:  ;.*)?$',line)
        if not m:continue
        v,expr=m.groups()
        if 'loadInput.f32(i32 4, i32 0, i32 0, i8 0,' in expr:refs[v]='x'
        else:
            args=[refs.get(a) for a in re.findall(r'%\d+',expr)]
            if expr.startswith('fptoui float') and args==['x']:refs[v]='int'
            if expr.startswith('uitofp i32') and args==['int']:refs[v]='float'
            if expr.startswith('fadd ') and args==['float'] and '5.000000e-01' in expr:refs[v]='center'
            if expr.startswith('fadd ') and args==['center','center']:refs[v]='twice'
            if expr.startswith('fsub float -1.000000e+00, %'):refs[v]='bias'
            if expr.startswith('fmul ') and len(args)==2 and 'center' in args:
                reciprocal[v]=re.findall(r'%\d+',expr)[1-args.index('center')]
                refs[v]='uv'
            if '@dx.op.tertiary.f32(i32 46,' not in expr:continue
            split=args==['uv'] and 'float 2.000000e+00, float -1.000000e+00)' in expr
            if not split and 'twice' not in args[:2]:continue
            bias=None
            if len(args)==3 and args[2]=='bias':
                bias=re.findall(r'%\d+',expr)[2]
                expr=expr.replace('float '+bias+')','float -1.000000e+00)')
            elif not split and (len(args)!=2 or not expr.endswith('float -1.000000e+00)')):continue
            inv=reciprocal[re.findall(r'%\d+',expr)[0]] if split else re.findall(r'%\d+',expr)[1-args.index('twice')]
            block=f"""  %mrPacked = {expr}
  %mrWidth = fdiv float 1.000000e+00, {inv}
  %mrRaw = fmul float %mrWidth, {fp(65/1340)}
  %mrRounded = fadd float %mrRaw, 5.000000e-01
  %mrInt = fptoui float %mrRounded to i32
  %mrN = uitofp i32 %mrInt to float
  %mrSide = fmul float %mrN, 1.200000e+01
  %mrCenter = fsub float %mrWidth, %mrSide
  %mrPadding = fmul float %mrN, 4.000000e+00
  %mrLogical = fadd float %mrWidth, %mrPadding
  %mrPixel = fmul float %mrPacked, %mrWidth
  %mrMinus = fsub float 0.000000e+00, %mrCenter
  %mrHi = fcmp ogt float %mrPixel, %mrCenter
  %mrLo = fcmp olt float %mrPixel, %mrMinus
  %mrPos = fsub float %mrPixel, %mrCenter
  %mrNeg = fadd float %mrPixel, %mrCenter
  %mrR = select i1 %mrHi, float %mrPos, float 0.000000e+00
  %mrDelta = select i1 %mrLo, float %mrNeg, float %mrR
  %mrStretch = fmul float %mrDelta, {fp(1/3)}
  %mrCamera = fadd float %mrPixel, %mrStretch
  {v} = fdiv float %mrCamera, %mrLogical"""
            if bias:
                block=block.replace(f'{v} = fdiv','%mrMapped = fdiv')
                block+=f"\n  %mrBias = fadd float 1.000000e+00, {bias}\n  {v} = fadd float %mrMapped, %mrBias"
            out=Path('light-variants')/path.name
            patch=ir.with_suffix('.asm')
            patch.write_text(txt.replace(line,block))
            subprocess.run(['./assemble.exe',str(patch),str(out)],check=True)
            src=path.read_bytes()
            out.with_suffix('.key').write_bytes(src[:20]+struct.pack('<I',len(src)))
            return 'projected'
    return 'no match'
Path('light-variants').mkdir(exist_ok=True)
with concurrent.futures.ThreadPoolExecutor(4) as pool: print(collections.Counter(pool.map(project,Path('light-src').glob('*.dxil'))))
