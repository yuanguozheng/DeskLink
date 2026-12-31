from pathlib import Path
import re,json,sys,statistics
rows=[]
for line in Path(sys.argv[1]).read_text(errors='replace').splitlines():
 m=re.search(r'scene_(?:swap|display) id=(\d+) us=(\d+) wall_ms=(\d+)',line)
 if m:
  value,at,wall=map(int,m.groups());age=re.search(r"display_us=(\d+)",line);rows.append((value>>20,value&0xfffff,at,wall,int(age[1]) if age else None))
rows.sort(key=lambda v:v[2])
# GPU 回调可能稍晚完成；按原始时刻排序后再次去掉连续重复编号。
rows=[v for i,v in enumerate(rows) if i==0 or v[:2]!=rows[i-1][:2]]
def q(values,p):
 v=sorted(values)
 return round(v[max(0,(len(v)*p+99)//100-1)]/1000,3) if v else None
out={}
for phase,name in [(1,'scroll'),(2,'drag'),(3,'video'),(4,'browser')]:
 r=[v for v in rows if v[0]==phase]
 if not r:out[name]={'unique':0};continue
 # 每段去掉开始 5 秒和结束 1 秒，保留独立的完整时长结果。
 a,b=r[0][2]+5_000_000,r[-1][2]-1_000_000
 stable=[v for v in r if a<=v[2]<=b]
 gaps=[t[2]-s[2] for s,t in zip(stable,stable[1:])]
 duration=(stable[-1][2]-stable[0][2])/1e6 if len(stable)>1 else 0
 missing=sum(max(0,((t[1]-s[1])%(720 if phase==3 else 1048576))-1) for s,t in zip(stable,stable[1:]))
 out[name]=dict(unique=len(stable),duration_s=round(duration,3),effective_fps=round((len(stable)-1)/duration,3) if duration else 0,p50_ms=q(gaps,50),p95_ms=q(gaps,95),p99_ms=q(gaps,99),max_ms=q(gaps,100),over25ms=sum(v>25000 for v in gaps),source_ids_skipped=missing,all_unique=len(r),first_wall_ms=r[0][3],last_wall_ms=r[-1][3])
for phase,name in [(1,'scroll'),(2,'drag'),(3,'video'),(4,'browser')]:
 r=[v for v in rows if v[0]==phase]
 if not r:continue
 full_gaps=[t[2]-s[2] for s,t in zip(r,r[1:])]
 full_duration=(r[-1][2]-r[0][2])/1e6
 out[name].update(all_effective_fps=round((len(r)-1)/full_duration,3) if full_duration else 0,all_p99_ms=q(full_gaps,99),all_max_ms=q(full_gaps,100))
 ages=[v[4] for v in r if r[0][2]+5_000_000<=v[2]<=r[-1][2]-1_000_000 and v[4] is not None]
 if ages:out[name].update(display_p50_ms=q(ages,50),display_p99_ms=q(ages,99),display_max_ms=q(ages,100))
print(json.dumps(out,ensure_ascii=False,indent=2))
