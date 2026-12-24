#!/usr/bin/env python3
"""Dump the UDF structure of a BD ISO (UDF 2.50 with metadata partition)."""
import sys, struct, os
BS = 2048
f = open(sys.argv[1], "rb"); SIZE = os.path.getsize(sys.argv[1]); NBLK = SIZE // BS
def blk(n, count=1): f.seek(n*BS); return f.read(BS*count)
def tag(b): return struct.unpack_from("<HHBBHHHI", b, 0)  # id, ver, cksum, res, serial, crc, crclen, loc
def regid(b): return (b[0], b[1:24].rstrip(b"\0").decode("latin1", "replace"), b[24:32].hex())
def dstr(b): 
    n = b[-1]
    if n == 0: return ""
    body = b[1:n]
    return body.decode("latin1") if b[0] == 8 else body.decode("utf-16-be", "replace")
def ts(b):
    tz, y, mo, d, h, mi, s = struct.unpack_from("<HHBBBBB", b, 0); return f"{y}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} tz=0x{tz:04x}"
def long_ad(b): ln, lbn, pref = struct.unpack_from("<IIH", b, 0); return (ln & 0x3fffffff, ln >> 30, lbn, pref, b[10:16].hex())
def short_ad(b): ln, lbn = struct.unpack_from("<II", b, 0); return (ln & 0x3fffffff, ln >> 30, lbn)
def extent_ad(b): return struct.unpack_from("<II", b, 0)
print(f"image: {SIZE} bytes = {NBLK} blocks")
print("VRS:", [blk(16+i)[1:6] for i in range(3)])
for loc in (256, NBLK-1, NBLK-257):
    b = blk(loc); t = tag(b)
    if t[0] == 2: print(f"AVDP @{loc}: main={extent_ad(b[16:24])} reserve={extent_ad(b[24:32])} serial={t[4]}")
    else: print(f"@{loc}: tag {t[0]} (no AVDP)")
main = extent_ad(blk(256)[16:24])
pmaps = []; lvd_fsd = None; lvid_ext = None; pd_start = None
def dump_vds(start, length, label):
    print(f"--- {label} VDS @{start} len {length}")
    for i in range(length // BS):
        b = blk(start+i); t = tag(b)
        if t[0] == 0: continue
        if t[0] == 1:
            print(f"  PVD: vdsnum={struct.unpack_from('<I',b,16)[0]} volid='{dstr(b[24:56])}' seq={struct.unpack_from('<HHHH',b,56)} charsetlist={struct.unpack_from('<II',b,64)} volset='{dstr(b[72:200])}' appid={regid(b[344:376])} rec={ts(b[376:388])} implid={regid(b[388:420])} flags={struct.unpack_from('<H',b,488)[0]} charset={b[200:264][:24]}")
        elif t[0] == 4:
            iu = b[52:]; print(f"  IUVD: id={regid(b[20:52])} lvid='{dstr(iu[64:192])}' info=('{dstr(iu[192:228])}','{dstr(iu[228:264])}','{dstr(iu[264:300])}') implid={regid(iu[300:332])}")
        elif t[0] == 5:
            global pd_start
            fl, pn = struct.unpack_from("<HH", b, 20); acc, st, ln = struct.unpack_from("<III", b, 184); pd_start = st
            phd = b[56:184]
            print(f"  PD: flags={fl} partnum={pn} contents={regid(b[24:56])} access={acc} start={st} len={ln} implid={regid(b[196:228])}")
            print(f"      PHD: unallocTable={short_ad(phd[0:8])} unallocBitmap={short_ad(phd[8:16])} integrity={short_ad(phd[16:24])} freedTable={short_ad(phd[24:32])} freedBitmap={short_ad(phd[32:40])}")
        elif t[0] == 6:
            global lvd_fsd, lvid_ext
            lbs = struct.unpack_from("<I", b, 212)[0]; lvd_fsd = long_ad(b[248:264]); mtl, npm = struct.unpack_from("<II", b, 264); lvid_ext = extent_ad(b[432:440])
            print(f"  LVD: lvid='{dstr(b[84:212])}' blocksize={lbs} domain={regid(b[216:248])} fsd_longad={lvd_fsd} maptablelen={mtl} nmaps={npm} implid={regid(b[272:304])} integrity_ext={lvid_ext}")
            off = 440
            for m in range(npm):
                mt, ml = b[off], b[off+1]
                if mt == 1:
                    print(f"      map{m}: type1 vsn={struct.unpack_from('<H',b,off+2)[0]} partnum={struct.unpack_from('<H',b,off+4)[0]}"); pmaps.append(("phys",))
                else:
                    ident = regid(b[off+4:off+36]); vsn, pn, mfl, mml, mbl, aus = struct.unpack_from("<HHIIII", b, off+36); alu = struct.unpack_from("<H", b, off+56)[0]; flg = b[off+58]
                    print(f"      map{m}: type2 len={ml} id={ident} vsn={vsn} partnum={pn} metaFile={mfl} mirror={mml} bitmap={mbl:#x} allocUnit={aus} alignUnit={alu} flags={flg}"); pmaps.append(("meta", mfl, mml, mbl))
                off += ml
        elif t[0] == 7:
            n = struct.unpack_from("<I", b, 20)[0]; print(f"  USD: n={n} {[extent_ad(b[24+8*k:32+8*k]) for k in range(n)]}")
        elif t[0] == 8: print("  TD")
        else: print(f"  tag {t[0]} @{start+i}")
dump_vds(main[1], main[0], "main")
res = extent_ad(blk(256)[24:32]); dump_vds(res[1], res[0], "reserve")
if lvid_ext:
    b = blk(lvid_ext[1]); t = tag(b)
    if t[0] == 9:
        rec = ts(b[16:28]); ityp = struct.unpack_from("<I", b, 28)[0]; nxt = extent_ad(b[32:40]); uid = struct.unpack_from("<Q", b, 40)[0]; npart, liu = struct.unpack_from("<II", b, 72)
        fst = struct.unpack_from("<%dI" % npart, b, 80); szt = struct.unpack_from("<%dI" % npart, b, 80+4*npart); iu = b[80+8*npart:80+8*npart+liu]
        print(f"LVID @{lvid_ext[1]}: rec={rec} type={ityp} next={nxt} nextUniqueID={uid} nparts={npart} free={fst} size={szt} implid={regid(iu[0:32])} files={struct.unpack_from('<I',iu,32)[0]} dirs={struct.unpack_from('<I',iu,36)[0]} minread=0x{struct.unpack_from('<H',iu,40)[0]:04x} minwrite=0x{struct.unpack_from('<H',iu,42)[0]:04x} maxwrite=0x{struct.unpack_from('<H',iu,44)[0]:04x} len_iu={liu}")
        nb = blk(lvid_ext[1]+1); print(f"   next block tag: {tag(nb)[0]}")
# metadata file
def dump_efe(b, label, where):
    t = tag(b)
    prior, strat, sp, maxe, r, ftype = struct.unpack_from("<IHHHBB", b, 16); parent = b[28:34].hex(); flags = struct.unpack_from("<H", b, 34)[0]
    uid, gid, perm, links, rf, rda, rl = struct.unpack_from("<IIIHBBI", b, 36); info, objsz, lbr = struct.unpack_from("<QQQ", b, 56)
    at, mt, ct, att = b[80:92], b[92:104], b[104:116], b[116:128]; ckpt = struct.unpack_from("<I", b, 128)[0]; eaicb = long_ad(b[136:152]); sdicb = long_ad(b[152:168]); impl = regid(b[168:200]); uniq = struct.unpack_from("<Q", b, 200)[0]; lea, lad = struct.unpack_from("<II", b, 208)
    print(f"{label} EFE@{where}: tag={t[0]} serial={t[4]} ftype={ftype} strat={strat}/{sp} maxent={maxe} flags=0x{flags:04x} parent={parent} uid={uid} gid={gid} perm=0x{perm:x} links={links} info={info} objsz={objsz} lbr={lbr} ckpt={ckpt} eaicb={eaicb} sdicb={sdicb} impl={impl} uniq={uniq} L_EA={lea} L_AD={lad}")
    print(f"      times a={ts(at)} m={ts(mt)} c={ts(ct)} attr={ts(att)}")
    ea = b[216:216+lea]
    if lea: 
        # EA header descriptor
        et = tag(ea); print(f"      EA header tag={et[0]} impl_loc={struct.unpack_from('<I',ea,16)[0]} app_loc={struct.unpack_from('<I',ea,20)[0]}")
        off = 24
        while off + 12 <= lea:
            atype, asub, res_, alen = struct.unpack_from("<IBBI", ea, off) if False else (struct.unpack_from("<I", ea, off)[0], ea[off+4], ea[off+5], struct.unpack_from("<I", ea, off+8)[0])
            extra = ""
            if atype == 2048: extra = f" impl_use_len={struct.unpack_from('<I',ea,off+12)[0]} id={regid(ea[off+16:off+48])} data={ea[off+48:off+alen].hex()}"
            print(f"      EA type={atype} subtype={asub} len={alen}{extra}")
            if alen == 0: break
            off += alen
    ads = b[216+lea:216+lea+lad]; adtype = flags & 7
    if adtype == 0: print(f"      ADs(short): {[short_ad(ads[i:i+8]) for i in range(0, min(lad, 64), 8)]}{' ...' if lad > 64 else ''}")
    elif adtype == 1: print(f"      ADs(long): {[long_ad(ads[i:i+16]) for i in range(0, min(lad, 96), 16)]}{' ...' if lad > 96 else ''}  count={lad//16}")
    elif adtype == 3: print(f"      embedded data {lad} bytes")
    return ftype, flags & 7, ads, lad
for pm in pmaps:
    if pm[0] == "meta":
        for nm, loc in (("metaFile", pm[1]), ("metaMirror", pm[2])):
            if loc == 0xffffffff: continue
            ft, adt, ads, lad = dump_efe(blk(pd_start+loc), nm, f"phys+{loc}")
            if nm == "metaFile":
                meta_extents = [short_ad(ads[i:i+8]) for i in range(0, lad, 8)]
        if pm[3] != 0xffffffff:
            dump_efe(blk(pd_start+pm[3]), "metaBitmap", f"phys+{pm[3]}")
# resolve metadata partition block -> physical block
def meta2phys(mb):
    for ln, _typ, lbn in meta_extents:
        nblk = ln // BS
        if mb < nblk: return pd_start + lbn + mb
        mb -= nblk
    raise ValueError("meta block out of range")
print("metadata partition extents (phys):", [(ln//BS, lbn) for ln, typ, lbn in meta_extents])
# FSD
fsd_pb = meta2phys(lvd_fsd[2]) if lvd_fsd[3] == 1 else pd_start + lvd_fsd[2]
b = blk(fsd_pb); t = tag(b)
root = long_ad(b[400:416])
print(f"FSD @{fsd_pb} (tag {t[0]}): rec={ts(b[16:28])} il={struct.unpack_from('<HH',b,28)} cs={struct.unpack_from('<II',b,32)} fsnum={struct.unpack_from('<II',b,40)} lvid='{dstr(b[112:240])}' fsid='{dstr(b[304:336])}' root={root} domain={regid(b[416:448])} next={long_ad(b[448:464])} sysstream={long_ad(b[464:480])}")
print("   block after FSD tag:", tag(blk(fsd_pb+1))[0])
# root dir
def resolve(la): return meta2phys(la[2]) if la[3] == 1 else pd_start + la[2]
rb = blk(resolve(root)); ft, adt, ads, lad = dump_efe(rb, "root", resolve(root))
# read directory data
def read_extents(adt, ads, lad, info, pref_default):
    data = b""
    if adt == 3: return ads[:info]
    if adt == 0:
        for i in range(0, lad, 8):
            ln, typ, lbn = short_ad(ads[i:i+8]); 
            if ln == 0: continue
            pb = meta2phys(lbn) if pref_default == 1 else pd_start + lbn; f.seek(pb*BS); data += f.read(ln)
    else:
        for i in range(0, lad, 16):
            ln, typ, lbn, pref, _ = long_ad(ads[i:i+16]);
            if ln == 0: continue
            pb = meta2phys(lbn) if pref == 1 else pd_start + lbn; f.seek(pb*BS); data += f.read(ln)
    return data[:info]
info = struct.unpack_from("<Q", rb, 56)[0]
d = read_extents(adt, ads, lad, info, root[3])
print(f"root dir data {len(d)} bytes; FIDs:")
off = 0; shown = 0; children = []
while off + 38 <= len(d):
    t = tag(d[off:off+16]); 
    if t[0] != 257: print("   non-FID tag", t[0], "at", off); break
    ver, chars, lfi = struct.unpack_from("<HBB", d, off+16); icb = long_ad(d[off+20:off+36]); liu = struct.unpack_from("<H", d, off+36)[0]
    iu = d[off+38:off+38+liu]; name = d[off+38+liu:off+38+liu+lfi]
    total = 38 + liu + lfi; pad = (4 - total % 4) % 4
    nm = "" if lfi == 0 else (name[1:].decode("latin1") if name[0] == 8 else name[1:].decode("utf-16-be"))
    if shown < 12: print(f"   FID ver={ver} chars=0x{chars:02x} name='{nm}' icb={icb} liu={liu} iu={iu.hex()} pad={pad} serial={t[4]}")
    shown += 1; children.append((nm, chars, icb)); off += total + pad
print(f"   total FIDs: {shown}")
# dump a couple of file EFEs: index.bdmv inside BDMV, and one m2ts
def find(children, name):
    for nm, _ch, icb in children:
        if nm == name: return icb
for nm, _ch, icb in children:
    if nm == "BDMV":
        bb = blk(resolve(icb)); ft, adt, ads, lad = dump_efe(bb, "BDMV dir", resolve(icb)); info = struct.unpack_from("<Q", bb, 56)[0]
        dd = read_extents(adt, ads, lad, info, icb[3]); off = 0; kids = []
        while off + 38 <= len(dd):
            ver, chars, lfi = struct.unpack_from("<HBB", dd, off+16); icb2 = long_ad(dd[off+20:off+36]); liu = struct.unpack_from("<H", dd, off+36)[0]
            name = dd[off+38+liu:off+38+liu+lfi]; total = 38 + liu + lfi; pad = (4 - total % 4) % 4
            nm2 = "" if lfi == 0 else name[1:].decode("latin1"); kids.append((nm2, chars, icb2)); off += total + pad
        print("   BDMV children:", [k[0] for k in kids])
        ib = find(kids, "index.bdmv"); dump_efe(blk(resolve(ib)), "index.bdmv", resolve(ib))
        st = find(kids, "STREAM"); sb = blk(resolve(st)); ft, adt, ads, lad = dump_efe(sb, "STREAM dir", resolve(st)); info = struct.unpack_from("<Q", sb, 56)[0]
        dd = read_extents(adt, ads, lad, info, st[3]); off = 0; first = None; count = 0
        while off + 38 <= len(dd):
            ver, chars, lfi = struct.unpack_from("<HBB", dd, off+16); icb2 = long_ad(dd[off+20:off+36]); liu = struct.unpack_from("<H", dd, off+36)[0]
            name = dd[off+38+liu:off+38+liu+lfi]; total = 38 + liu + lfi; pad = (4 - total % 4) % 4
            if lfi and first is None: first = (name[1:].decode("latin1"), icb2)
            count += 1; off += total + pad
        print(f"   STREAM has {count} FIDs; first={first[0]}"); dump_efe(blk(resolve(first[1])), first[0], resolve(first[1]))
# space bitmap
print("--- Space bitmap (from PHD):")
pdb = blk(main[1]+2); 
