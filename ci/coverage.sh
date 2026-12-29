#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
dest="$PWD/target/profile"
mkdir -p "$dest" coverage
rm -f "$dest"/*.profraw
export LLVM_PROFILE_FILE="$dest/%p-%m.profraw"
export RUSTFLAGS="${RUSTFLAGS:-} -C instrument-coverage"
bin="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin"
cov="${LLVM_COV:-$bin/llvm-cov}"
prof="${LLVM_PROFDATA:-$bin/llvm-profdata}"
cargo test --locked --offline --features volume,host-zstd --message-format=json > "$dest/build.json"
if test -f host/Cargo.lock; then
 cargo test --locked --offline --manifest-path host/Cargo.toml --message-format=json >> "$dest/build.json"
fi
python3 - "$dest" "$cov" "$prof" <<'PY'
import json,sys,subprocess,pathlib
base,cov,prof=sys.argv[1:]
base=pathlib.Path(base)
objects=[]
for line in (base/'build.json').read_text().splitlines():
 if not line.startswith('{'): continue
 r=json.loads(line)
 if r.get('executable') and ('bin' in r.get('target',{}).get('kind',[]) or r.get('profile',{}).get('test')): objects+=['-object',r['executable']]
assert objects
db=base/'db.profdata'
subprocess.run([prof,'merge','-sparse',*base.glob('*.profraw'),'-o',db],check=True)
args=[*objects,'-instr-profile',str(db),'-ignore-filename-regex=/(tests|vendor|rustc|rustc-[^/]+|examples)/']
for mode,filename,opts in [('export','lcov.info',['-format=lcov']),('report','report.txt',[]),('show','lines.txt',['-show-line-counts-or-regions'])]:
 with open('coverage/'+filename,'w') as f:subprocess.run([cov,mode,*args,*opts],stdout=f,check=True)
print(open('coverage/report.txt').read())
summary=json.loads(subprocess.check_output([cov,'export',*args,'-summary-only']))['data'][0]
with open('coverage/summary.json','w') as f:json.dump(summary,f,indent=2)
missed=False
for item in summary['files']:
 for key in ['functions','lines']:
  metric=item['summary'][key]
  if metric['covered']!=metric['count']:
   missed=True
   print(item['filename'],key,metric['covered'],metric['count'])
if missed:sys.exit('Incomplete source line or function coverage. See coverage/lines.txt')
PY
