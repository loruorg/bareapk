"""What apps at rest take on macOS. Each app starts twice without a network, and the second start counts.

usage: rest.py PROGRAM IMAGE APKS OUT PART/PARTS
Footprint is what the activity monitor shows: the memory that belongs to the process, packed by the system or not. It is read from
outside 1, 3, 6, 15 and 40 s after the first picture. `vmmap` then says for each kind of memory what was changed.
"""
import concurrent.futures, ctypes, json, pathlib, shutil, statistics, subprocess, sys, threading, time

import psutil

program, image, apks, out, part = sys.argv[1], sys.argv[2], pathlib.Path(sys.argv[3]), pathlib.Path(sys.argv[4]).resolve(), sys.argv[5]
number, count = map(int, part.split("/"))
out.mkdir(parents=True, exist_ok=True)
libc = ctypes.CDLL(None)
MOMENTS = (1, 3, 6, 15, 40)


def usage(pid):
    """Footprint and resident memory in bytes, and processor time in ms (`rusage_info_v0`)."""
    words = (ctypes.c_uint64 * 64)()
    if libc.proc_pid_rusage(pid, 0, words) != 0:
        return 0, 0, 0
    return words[9], words[8], (words[2] + words[3]) / 1e6


def family(pid):
    try:
        return [p.pid for p in psutil.Process(pid).children(recursive=True)]
    except psutil.Error:
        return []


def look(pids):
    all_of = [usage(p) for p in pids]
    names = ("footprint", "resident", "processor")
    return {n: sum(u[i] for u in all_of) / (2**20 if i < 2 else 1) for i, n in enumerate(names)} | {"processes": len(pids)}


def start(apk, data, full):
    command = [program, "--data", str(data), "--image", image, "driver"]
    d = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
    shown, app, begin, found = threading.Event(), [], time.time(), {}

    def listen():
        for line in d.stdout:
            try:
                r = json.loads(line)
            except ValueError:
                continue
            if r.get("id") == 1:
                app.append((r.get("result") or {}).get("id"))
                found["error"] = r.get("error")
            if (r.get("event") or {}).get("event") == "first_frame" and "picture" not in found:
                found["picture"] = (time.time() - begin) * 1000
                shown.set()

    threading.Thread(target=listen, daemon=True).start()
    wishes = {"apk": str(apk), "offline": True, "locale": "en-US", "time_zone": "UTC"}
    d.stdin.write(json.dumps({"id": 1, "method": "start", "params": wishes}) + "\n")
    d.stdin.flush()
    shown.wait(60)
    at = time.time()
    if full and shown.is_set():
        for seconds in MOMENTS:
            time.sleep(max(0, at + seconds - time.time()))
            found[seconds] = look(family(d.pid))
        for pid in family(d.pid):
            text = subprocess.run(["vmmap", "-summary", str(pid)], capture_output=True, text=True).stdout
            (out / f"{apk.stem}-{pid}.vmmap.txt").write_text(text)
    else:
        time.sleep(8)
    try:
        d.stdin.write(json.dumps({"id": 2, "method": "stop", "params": {"app": app[0] if app else ""}}) + "\n")
        d.stdin.close()
        d.wait(20)
    except (OSError, subprocess.TimeoutExpired):
        d.kill()
    return found


def one(apk):
    data = out / f"data-{apk.stem}"
    start(apk, data, False)
    found = start(apk, data, True)
    if apk.stem in chosen:
        command = [program, "--data", str(data), "--image", image, "memory", "--offline", "--after", "14", "--lines", "30", str(apk)]
        report = subprocess.run(command, capture_output=True, text=True)
        (out / f"{apk.stem}.report.txt").write_text(report.stdout + report.stderr)
    shutil.rmtree(data, ignore_errors=True)
    return apk.stem, found


files = sorted(apks.glob("*.apk"))[number - 1 :: count]
chosen = {f.stem for f in files[:5]}
rows = []
with concurrent.futures.ThreadPoolExecutor(2) as pool:
    for name, found in pool.map(one, files):
        rows.append((name, found))
        if 40 not in found:
            print(f"{name:52} NO PICTURE {found}", flush=True)
            continue
        dead = [s for s in MOMENTS if not found[s]["processes"]]
        if dead:
            print(f"{name:52} DIED between {max([0, *[s for s in MOMENTS if s < dead[0]]])} and {dead[0]} s", flush=True)
            continue
        sizes = "  ".join(f"{s} s: {found[s]['footprint']:5.1f} own {found[s]['resident']:5.1f} resident" for s in (1, 6, 40))
        print(f"{name:52} picture {found['picture']:6.0f} ms  {sizes}  processor {found[40]['processor'] - found[6]['processor']:.0f} ms from 6 to 40 s", flush=True)
(out / "rows.json").write_text(json.dumps(rows))
good = [f for _, f in rows if 40 in f and all(f[s]["processes"] for s in MOMENTS)]
print(f"{len(good)} of {len(rows)} apps lived to the end")
for s in MOMENTS:
    for key in ("footprint", "resident"):
        v = [f[s][key] for f in good]
        print(f"{s:3} s {key:9} median {statistics.median(v):6.1f} mean {statistics.mean(v):6.1f} MB, {len(v)} apps")
