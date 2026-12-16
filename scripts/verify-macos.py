"""检查arm64 单架构二进制及 Apple Silicon 内嵌的代码页哈希。"""
from pathlib import Path
import hashlib,struct,plistlib
root=Path(__file__).resolve().parents[1] / "dist/DeskLink/DeskLink.app/Contents"
info=plistlib.loads((root/"Info.plist").read_bytes())
binary=(root/"MacOS"/info["CFBundleExecutable"]).read_bytes()
magic,cpu=struct.unpack_from("<II",binary)
assert magic==0xfeedfacf and cpu==0x100000c
part=binary
count,=struct.unpack_from("<I",part,16)
pos=32
for _ in range(count):
    cmd,size=struct.unpack_from("<II",part,pos)
    if cmd==0x1d:break
    pos+=size
else: raise ValueError("arm64 missing LC_CODE_SIGNATURE")
off,length=struct.unpack_from("<II",part,pos+8)
sig=part[off:off+length]
magic,_,_,_,start=struct.unpack_from(">5I",sig)
assert magic==0xfade0cc0
cd=sig[start:]
magic,_,_,flags,h,_,_,slots,limit,hs,kind,_,page=struct.unpack_from(">9I4B",cd)
assert magic==0xfade0c02 and kind==2 and hs==32 and flags&2 and limit==off
for j in range(slots):
    digest=hashlib.sha256(part[j<<page:min(limit,(j+1)<<page)]).digest()
    assert digest==cd[h+j*hs:h+(j+1)*hs]
print("arm64 SHA256 pages verified",slots)
