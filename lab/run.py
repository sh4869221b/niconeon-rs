"""Explicitly invoked Windows experiment. Compare release test binaries on one runner."""
import csv
import hashlib
import json
import math
import os
import platform
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
from pathlib import Path
from inject import inject

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
OUT = ROOT / "samples"
CLIP = HERE / "clock1080.mp4"


def process(*args, cwd=ROOT, capture=False, **kwargs):
    result = subprocess.run(args, cwd=cwd, text=True, encoding="utf-8", check=True,
                            stdout=subprocess.PIPE if capture else None, **kwargs)
    return result.stdout.strip() if capture else None


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def save(path, data):
    path.write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


def build(temp, tag, ref):
    if not re.fullmatch("[A-Za-z0-9_-]+", tag) or not re.fullmatch("[a-f0-9]{40}", ref):
        raise ValueError((tag, ref))
    src = temp / tag
    process("git", "worktree", "add", "--detach", str(src), ref)
    if process("git", "rev-parse", "HEAD", cwd=src, capture=True) != ref:
        raise RuntimeError("checkout mismatch")
    inject(src)
    env = dict(os.environ, CARGO_TARGET_DIR=str(temp / "build"))
    if (temp / "build").exists():
        process("cargo", "clean", "-p", "niconeon-rs", "--release", cwd=src, env=env)
    stream = process("cargo", "test", "--no-run", "--release", "--locked",
                     "--message-format=json-render-diagnostics", cwd=src, env=env, capture=True)
    artifacts = [json.loads(line) for line in stream.splitlines()]
    [exe] = [a["executable"] for a in artifacts if a.get("executable") and a.get("profile", {}).get("test")]
    target = temp / f"{tag}.exe"
    shutil.copy2(exe, target)
    print("BUILD", tag, ref, sha(target))
    return target


def timing(xs):
    xs = sorted(xs)
    if not xs:
        return None
    return [len(xs), *(round(v / 1e6, 4) for v in (
        statistics.mean(xs), statistics.median(xs), xs[math.ceil(.95*len(xs))-1],
        xs[math.ceil(.99*len(xs))-1], xs[-1]))]


def stats(path):
    with path.open() as f:
        rows = [{k: int(v) for k, v in row.items()} for row in csv.DictReader(f)]
    summary = {k: timing([r[k] for r in rows if r[k] > 0]) for k in
               ("render", "transfer", "upload", "advance", "ink", "controls", "end", "present")}
    summary["captions_end"] = timing([r["advance"] + r["ink"] + r["end"] for r in rows])
    summary["captions"] = timing([r["advance"] + r["ink"] for r in rows])
    summary["video_work"] = timing([r["transfer"] + r["upload"] for r in rows if r["transfer"]])
    summary["visible_avg"] = round(statistics.mean(r["visible"] for r in rows), 3)
    summary["visible_max"] = max(r["visible"] for r in rows)
    if path.stem != "fixed":
        summary["first_video"] = round(rows[0]["wall"] / 1e6, 3)
        summary["ready"] = round(next((r["wall"] / 1e6 for r in rows if r["ready"]), -1), 3)
        summary["first_caption"] = round(next((r["wall"] / 1e6 for r in rows if r["visible"]), -1), 3)
        summary["wall"] = timing([b["wall"] - a["wall"] for a,b in zip(rows,rows[1:])])
        video = [r for i,r in enumerate(rows) if i == 0 or r["pts"] != rows[i-1]["pts"]]
        summary["video_dt"] = timing([b["wall"] - a["wall"] for a,b in zip(video,video[1:])])
        # On a replay the clock can restart before the first new bitmap.
        # Keep that interval in readiness, separate from steady video cadence.
        fresh = [r for r in rows if r["transfer"]]
        fresh = [r for i,r in enumerate(fresh) if not i or fresh[i-1]["pts"] != r["pts"]]
        summary["fresh_start"] = round(fresh[0]["wall"]/1e6, 3)
        summary["fresh_count"] = len(fresh)
        summary["fresh_video_dt"] = timing([b["wall"]-a["wall"] for a,b in zip(fresh,fresh[1:])])
        summary["caption_dt"] = timing([b["wall"] - a["wall"] for a,b in zip(rows,rows[1:])
                                        if a["visible"] and b["visible"] and a["ms"] != b["ms"]])
    return summary


def run(temp):
    config = json.loads((HERE / "run.json").read_text())
    variants = config["variants"]
    global CLIP
    sources={"clock1080":(8000,30,"399e028cce19abf2771f128a08ea864711a8f798efa1a981c96b9dc98b042195"),
             "clock32":(32000,30,"0cfbb125c47df3cd72dba4bea23e296273b941724ce4c353033d334b8aa735b3"),
             "clock60":(8000,60,"7ed7dab91752b65daa16010e02b558598926c0f2a9bbc90be894dc10ad6e75b6")}
    source=config.get("clip","clock1080")
    duration,fps,digest=sources[source]
    CLIP=HERE/(source+".mp4")
    if sha(CLIP) != digest:
        raise ValueError("wrong synthetic clip")
    OUT.mkdir(exist_ok=False)
    host = {"config":config, "run":os.getenv("GITHUB_RUN_ID"), "image":os.getenv("ImageVersion"),
            "os":platform.platform(), "cpu":platform.processor(), "logical":os.cpu_count(),
            "rustc":process("rustc", "-Vv", capture=True), "clip":sha(CLIP),"duration_ms":duration,"fps":fps,
            "lab":process("git","rev-parse","HEAD",capture=True)}
    save(OUT / "config.json", host)
    print(json.dumps(host))
    built, progs = {}, {}
    for tag, revision in variants.items():
        if revision not in built:
            built[revision] = build(temp,tag,revision)
        progs[tag] = built[revision]
    proofs = {}
    mismatches = []
    for rep in range(1, 1 + config["repeats"]):
        for scene in config["scenes"]:
            for rate in config["rates"]:
                tags = list(progs)
                if config.get("balanced_order",False):
                    # Latin rotations and their reversals give every variant
                    # the same number of early, middle and late starts.
                    k=(rep-1)%len(tags)
                    tags=tags[k:]+tags[:k]
                    if ((rep-1)//len(tags))%2:
                        tags.reverse()
                elif rep % 2 == 0:
                    tags.reverse()
                if config.get("cross_clock"):
                    assert config["verify_live"] and not config.get("switches") and not config.get("fixed_only")
                    schedules=temp/f"clock-{scene}-{rate}-{rep}"
                    schedules.mkdir()
                for tag in tags:
                    label = f"{tag}-{scene}-{rate}-{rep}"
                    folder = OUT / label
                    folder.mkdir()
                    env = dict(os.environ, LAB_DIR=str(folder), LAB_CLIP=str(CLIP),
                               LAB_RATE=str(rate), LAB_SCENE=scene,LAB_LENGTH_MS=str(duration))
                    if config.get("cross_clock"):
                        env["LAB_TRANSFER_CLOCK"]=str(schedules)
                        if tag==tags[0]:
                            env["LAB_SAVE_CLOCK"]="1"
                    if tag in config.get("posted",[]):
                        env["LAB_POSTED"]="1"
                    if tag in config.get("switches",{}):
                        assert rate==1 and not config.get("fixed_only") and not config.get("cycle")
                        env["LAB_SWITCHES"]=str(config["switches"][tag])
                        if config.get("resumes"):
                            env["LAB_RESUMES"]="1"
                    if "timer_probe_ms" in config:
                        env["LAB_TIMER_MS"] = str(config["timer_probe_ms"][tag])
                    if config.get("upload", False):
                        env["LAB_UPLOAD"] = "1"
                    if tag in config.get("scoped", []):
                        env["LAB_SCOPED"]="1"
                        if rep==1 and scene in config.get("cycle",[]) and rate==1:
                            env["LAB_CYCLE"]="1"
                    if scene in config.get("views",{}):
                        env["LAB_VIEW"]=config["views"][scene]
                    if tag in config.get("period",{}):
                        env["LAB_PERIOD"]=str(config["period"][tag])
                    if config.get("pattern", False):
                        env["LAB_PATTERN"]="1"
                        env["LAB_FAULT"]=config.get("faults",{}).get(tag,"")
                        if config.get("all_transfers"):
                            env["LAB_ALL_TRANSFERS"]="1"
                    if config.get("labels", False):
                        env["LAB_LABELS"]="1"
                    if config.get("surfaces", False):
                        env["LAB_SURFACES"] = "1"
                    if config.get("verify_live", False):
                        env["LAB_VERIFY_LIVE"] = "1"
                    if config.get("edges", False):
                        env["LAB_EDGES"] = "1"
                    if tag in config.get("direct", []):
                        env["LAB_DIRECT"] = "1"
                    if config.get("large", False):
                        env["LAB_LARGE"] = "1"
                    if config.get("fixed_only", False):
                        env["LAB_FIXED_ONLY"] = "1"
                    if config.get("fixed_only", False) or rep == 1 and config.get("proof", True):
                        env["LAB_PROOF"] = "1"
                    print("START", label)
                    process(progs[tag], "player::smoke::profile_synthetic", "--exact",
                            "--ignored", "--nocapture", "--test-threads=1", env=env, timeout=210)
                    if "LAB_PATTERN" in env and not "LAB_FIXED_ONLY" in env:
                        source = json.loads((folder/"source.json").read_text())
                        print("UPLOAD",label,source)
                        assert source.get("bytes")==8294400 and source.get("diff")==0
                        optimized = tag in config.get("mapped",[]) and not env.get("LAB_FAULT")
                        assert source.get("copies",0)>40 if optimized else source["copies"]==0
                        if config.get("all_transfers"):
                            all_rows=json.loads((folder/"transfers.json").read_text())
                            assert len(all_rows)>=45 and all(q["observed"]["diff"]==0 for q in all_rows)
                        if source.get("diff",0):
                            raise RuntimeError("upload pixels differ")
                    if "LAB_SURFACES" in env:
                        transfers = json.loads((folder/"surfaces.json").read_text())
                        for sample in sorted(folder.glob("sample-*.raw")):
                            _,mode,kind=sample.stem.split("-")
                            transfers[mode][kind]=sha(sample)
                            sample.unlink()
                        save(folder/"surfaces.json",transfers)
                        print("SURFACES",label,json.dumps(transfers))
                    if "LAB_VERIFY_LIVE" in env:
                        passed=json.loads((folder/"verified.json").read_text())
                        for attempt,meta in passed.items():
                            print("VERIFIED",label,attempt,meta["frames"],meta["lines"],meta["distinct"])
                    if config.get("cross_clock"):
                        source=OUT/f"{tags[0]}-{scene}-{rate}-{rep}"
                        expected=json.loads((source/"retimed.json").read_text())
                        supplied=json.loads((source/"verified.json").read_text())
                        actual=json.loads((folder/"retimed.json").read_text())
                        assert actual==expected
                        digests={}
                        for attempt,item in actual.items():
                            with (source/(attempt+".csv")).open() as stream:
                                ready=sum(int(x["ready"]) for x in csv.DictReader(stream))
                            assert item["frames"]==ready
                            assert item["ids"]==supplied[attempt]["ids"] and item["lines"]==supplied[attempt]["lines"]
                            digests[attempt]=sha(schedules/(attempt+".json"))
                        save(folder/"clock.json",{"source":tags[0],"digest":digests})
                        print("CROSS",label,tags[0],[(d["frames"],d["lines"]) for d in actual.values()])
                    if "LAB_SWITCHES" in env:
                        audit=json.loads((folder/"switches.json").read_text())
                        assert len(audit["events"])==31
                        if config.get("resumes"):
                            cases=json.loads((folder/"resumes.json").read_text())
                            assert len(cases)==32 and all(t["pts"]>t["from"] and t["fresh_ns"]>=t["first_ns"] for t in cases)
                        print("SWITCH",label,audit["buffers"],audit["geometry"]["frames"])
                    summary = {}
                    for path in sorted(folder.glob("*.csv")):
                        summary[path.stem] = stats(path)
                        print("TIMES", label, path.stem, json.dumps(summary[path.stem], separators=(",",":")))
                    if not config.get("fixed_only", False) and not all(x in summary for x in ("first", "replay")):
                        raise RuntimeError("missing playback data")
                    save(folder / "stats.json", summary)
                    if "LAB_PROOF" in env:
                        extra = json.loads((folder / "post.json").read_text())
                        print("PATH", label, extra)
                        if tag in config.get("recorded", []) and scene != "none" and not extra["recorded"]:
                            raise RuntimeError("no commands recorded")
                        if tag in config.get("direct", []) and extra["recorded"]:
                            raise RuntimeError("forced fallback used commands")
                        digests = {"geometry":sha(folder / "geometry.txt")}
                        for frame in sorted(folder.glob("*.bgra")):
                            digests[frame.name] = sha(frame)
                            if config.get("edges", False):
                                saved = temp / frame.name
                                if tag == tags[0]:
                                    shutil.copyfile(frame, saved)
                                    frame.unlink()
                                    continue
                                if digests[frame.name] != sha(saved):
                                    a,b = saved.read_bytes(),frame.read_bytes()
                                    assert len(a) == len(b)
                                    changes = [abs(x-y) for x,y in zip(a,b) if x != y]
                                    print("DIFF",label,frame.name,len(changes),"bytes",max(changes),"max",sum(changes),"sum")
                            frame.unlink()
                        if len(digests) < 20:
                            raise RuntimeError("missing readbacks")
                        save(folder / "proof.json", digests)
                        key = (scene,rate)
                        reference = proofs.setdefault(key, digests)
                        if reference != digests:
                            mismatches.append((label,[k for k in digests if digests[k] != reference.get(k)]))
                        print("PROOF",label,len(digests)-1,"frames",digests["geometry"],"matches",reference == digests)
    save(OUT / "mismatches.json", mismatches)
    if mismatches:
        raise RuntimeError(mismatches)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="nico-") as work:
        run(Path(work))
