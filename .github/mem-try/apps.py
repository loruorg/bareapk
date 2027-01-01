"""The test apps one by one under the stressed collector, with and without the start image. A red one tells its reason.
A process whose processor time stands still for 40 s hangs, and the system writes its stacks.

usage: apps.py TEST_PROGRAM FOLDER_WITH_THE_SOURCE OUT
"""
import concurrent.futures, os, pathlib, re, subprocess, sys, time

import psutil

program, source, out = sys.argv[1], pathlib.Path(sys.argv[2]), pathlib.Path(sys.argv[3]).resolve()
out.mkdir(parents=True, exist_ok=True)
apps = sorted(p.parent.name for p in (source / "tests/fixtures/apps").glob("*/expected.txt"))
LIMIT, STILL = 300, 40


def one(job):
    test, app = job
    log = out / f"{app}-{'image' if 'image' in test else 'plain'}.txt"
    start, last, since, how = time.time(), -1.0, time.time(), ""
    with open(log, "w") as file:
        command = [program, "--exact", test, "--nocapture"]
        process = psutil.Popen(command, cwd=source / "crates/bareapk-framework", env=dict(os.environ, APP=app), stdout=file, stderr=file)
        while process.poll() is None:
            time.sleep(2)
            try:
                used = sum(process.cpu_times()[:2])
            except psutil.Error:
                continue
            if used > last + 0.02:
                last, since = used, time.time()
            if time.time() - since > STILL or time.time() - start > LIMIT:
                how = "HANGS" if time.time() - since > STILL else "TAKES TOO LONG"
                if sys.platform == "darwin":
                    subprocess.run(["sample", str(process.pid), "2", "-mayDie", "-file", str(log.with_suffix(".stacks"))], capture_output=True)
                else:
                    tasks = pathlib.Path(f"/proc/{process.pid}/task").iterdir()
                    log.with_suffix(".stacks").write_text("\n".join(f"{(t / 'comm').read_text().strip()}: {(t / 'wchan').read_text()}" for t in tasks))
                process.kill()
                process.wait()
    if process.returncode == 0:
        log.unlink()
        return f"{test} {app}: good, {time.time() - start:.0f} s", True
    text = log.read_text(errors="replace")
    why = " | ".join(line.strip() for line in text.splitlines() if re.search(r"differs|expected |logged |end:|stays in memory|panicked|missing", line))
    return f"{test} {app}: RED {how} code {process.returncode}, {time.time() - start:.0f} s: {why[:600]}", False


bad = 0
for test in ("apps_log_what_a_phone_logs", "apps_log_the_same_with_the_start_image"):
    # The first one makes the start image for all.
    print(one((test, "hello"))[0], flush=True)
    with concurrent.futures.ThreadPoolExecutor(3) as pool:
        for line, good in pool.map(one, [(test, app) for app in apps if app != "hello"]):
            print(line, flush=True)
            bad += not good
print(f"{bad} red of {2 * len(apps)}")
