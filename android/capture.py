#!/usr/bin/env python3
"""Install the Bob Cast APK on the emulator, open it, and photograph its screens.

Navigation is done with the coordinates from the home screen dump: uiautomator
cannot dump while the receiver activity is in immersive full screen, so the
script never depends on a dump taken after leaving home.
"""
import glob, os, re, subprocess, sys, time
import xml.etree.ElementTree as ET

OUT = os.path.join("android", "out")
os.makedirs(OUT, exist_ok=True)
LOG = open(os.path.join(OUT, "steps.txt"), "w", encoding="utf-8")
PKG = "com.abanoub.bobcast"
problems = []


def log(msg):
    print(msg, flush=True)
    LOG.write(str(msg) + "\n")
    LOG.flush()


def adb(*args):
    r = subprocess.run(["adb", *args], capture_output=True)
    return r.stdout.decode("utf-8", "replace") + r.stderr.decode("utf-8", "replace")


def shot(name):
    data = subprocess.run(["adb", "exec-out", "screencap", "-p"], capture_output=True).stdout
    path = os.path.join(OUT, name + ".png")
    with open(path, "wb") as f:
        f.write(data)
    log("shot %s (%d bytes)" % (path, len(data)))


def dump(name):
    adb("shell", "rm", "-f", "/sdcard/ui.xml")
    out = adb("shell", "uiautomator", "dump", "/sdcard/ui.xml")
    path = os.path.join(OUT, name + ".xml")
    adb("pull", "/sdcard/ui.xml", path)
    nodes = []
    try:
        root = ET.parse(path).getroot()
    except Exception as exc:
        log("dump %s unusable (%r): %s" % (name, exc, out.strip()[:200]))
        return nodes
    for n in root.iter("node"):
        text = ((n.get("text") or "") + " " + (n.get("content-desc") or "")).strip()
        m = re.match(r"\[(\d+),(\d+)\]\[(\d+),(\d+)\]", n.get("bounds") or "")
        if not m:
            continue
        x1, y1, x2, y2 = map(int, m.groups())
        nodes.append({"text": text, "cx": (x1 + x2) // 2, "cy": (y1 + y2) // 2})
    log("screen %s: %s" % (name, [n["text"] for n in nodes if n["text"]][:20]))
    return nodes


def tap(x, y, why=""):
    log("tap %d,%d %s" % (x, y, why))
    adb("shell", "input", "tap", str(x), str(y))
    time.sleep(2.5)


def find(nodes, *needles):
    for n in nodes:
        for needle in needles:
            if needle and needle in n["text"]:
                return n
    return None


def focus():
    for line in adb("shell", "dumpsys", "window").splitlines():
        if "mCurrentFocus" in line:
            log("focus: " + line.strip())
            return


def start_home():
    log(adb("shell", "am", "start", "-W", "-n", PKG + "/.ui.HomeActivity").strip())
    time.sleep(3)
    focus()


log("== device")
log(adb("shell", "getprop", "ro.build.version.sdk").strip())
adb("shell", "wm", "size", "720x1600")
adb("shell", "wm", "density", "320")
adb("shell", "settings", "put", "secure", "immersive_mode_confirmations", "confirmed")
log(adb("shell", "wm", "size").strip())
log(adb("shell", "wm", "density").strip())

apks = sorted(glob.glob("android/prebuilt/*.apk"))
if not apks:
    log("NO APK FOUND under android/prebuilt/")
    sys.exit(1)
apk = apks[0]
log("== install %s" % apk)
log(adb("install", "-r", "-g", apk).strip())
log("installed: " + adb("shell", "pm", "list", "packages", PKG).strip())
adb("logcat", "-c")

log("== home")
start_home()
time.sleep(3)
shot("01-home")
nodes = dump("01-home")
receiver = find(nodes, "استقبال كشاشة")
recorder = find(nodes, "تسجيل الشاشة")
if not receiver or not recorder:
    problems.append("home screen labels not found")
    log("labels missing on the home screen")

log("== receiver")
if receiver:
    tap(receiver["cx"], receiver["cy"], "استقبال كشاشة")
    time.sleep(6)
    focus()
    shot("02-receiver")
    dump("02-receiver")
    adb("shell", "input", "keyevent", "KEYCODE_BACK")
    time.sleep(3)
    shot("02b-home-again")
    focus()

log("== recorder")
if recorder:
    start_home()
    tap(recorder["cx"], recorder["cy"], "تسجيل الشاشة")
    time.sleep(5)
    focus()
    shot("03-recorder")
    nodes = dump("03-recorder")
    consent = find(nodes, "Start now", "ابدأ الآن", "ابدأ التسجيل", "Start recording", "ابدأ")
    if consent:
        tap(consent["cx"], consent["cy"], "consent: " + consent["text"])
        time.sleep(5)
        focus()
        shot("04-recording")
        dump("04-recording")
        adb("shell", "input", "keyevent", "KEYCODE_BACK")
        time.sleep(2)
        adb("shell", "input", "keyevent", "KEYCODE_BACK")
        time.sleep(2)
    else:
        log("no consent dialog found after opening the recorder")
        problems.append("no consent dialog")

log("== real cast")
if receiver:
    adb("shell", "input", "keyevent", "KEYCODE_BACK")
    time.sleep(2)
    start_home()
    tap(receiver["cx"], receiver["cy"], "استقبال كشاشة")
    time.sleep(6)
    focus()
    shot("05-receiver-before-cast")
    dump("05-receiver-before-cast")
    log(adb("forward", "tcp:8009", "tcp:8009").strip())
    log(adb("forward", "--list").strip())
    sample = "android/prebuilt/testsrc-720x1280.h264"
    if not os.path.exists(sample):
        log("SAMPLE MISSING: %s" % sample)
        problems.append("sample missing")
    else:
        log("sample %s (%d bytes)" % (sample, os.path.getsize(sample)))
    sender = "test/cast-sender.js"
    if not os.path.exists(sender):
        log("SENDER MISSING: %s is not in the repo, skipping the live cast" % sender)
        problems.append("test/cast-sender.js missing")
    else:
        proc = subprocess.Popen(
            ["node", sender, "127.0.0.1", "8009", "--h264", sample, "--seconds", "8",
             "--size", "720x1280"],
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        time.sleep(5)
        shot("06-receiver-casting")
        dump("06-receiver-casting")
        time.sleep(2)
        shot("07-receiver-casting-later")
        try:
            out, _ = proc.communicate(timeout=40)
        except subprocess.TimeoutExpired:
            proc.kill()
            out, _ = proc.communicate()
        with open(os.path.join(OUT, "sender.log"), "w", encoding="utf-8") as f:
            f.write(out or "")
        log("sender output:\n" + (out or "")[:2000])
    time.sleep(2)
    shot("08-receiver-after-cast")
    dump("08-receiver-after-cast")

log("== logcat")
logcat = adb("logcat", "-d", "-v", "threadtime")
with open(os.path.join(OUT, "logcat.txt"), "w", encoding="utf-8") as f:
    f.write(logcat)
crash = [l for l in logcat.splitlines()
         if "FATAL EXCEPTION" in l or "E AndroidRuntime" in l or "beginning of crash" in l
         or "ANR in" in l or "Force finishing" in l or "has died" in l]
app_errors = [l for l in logcat.splitlines() if PKG in l and (" E " in l or " W " in l)]
with open(os.path.join(OUT, "crash.txt"), "w", encoding="utf-8") as f:
    f.write("\n".join(crash) if crash else "no crash lines")
with open(os.path.join(OUT, "app-errors.txt"), "w", encoding="utf-8") as f:
    f.write("\n".join(app_errors) if app_errors else "no app warnings or errors")
log("crash lines: %d" % len(crash))
for line in crash[:40]:
    log("  " + line)
log("app warn/error lines: %d" % len(app_errors))
for line in app_errors[:40]:
    log("  " + line)
log("problems: %s" % (problems or "none"))
log("done")
