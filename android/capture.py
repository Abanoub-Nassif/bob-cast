#!/usr/bin/env python3
"""Install the Bob Cast APK on the emulator, open it, and photograph its screens."""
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
    adb("shell", "uiautomator", "dump", "/sdcard/ui.xml")
    path = os.path.join(OUT, name + ".xml")
    adb("pull", "/sdcard/ui.xml", path)
    nodes = []
    try:
        root = ET.parse(path).getroot()
    except Exception as exc:
        log("xml parse failed: %r" % (exc,))
        return nodes
    for n in root.iter("node"):
        text = ((n.get("text") or "") + " " + (n.get("content-desc") or "")).strip()
        m = re.match(r"\[(\d+),(\d+)\]\[(\d+),(\d+)\]", n.get("bounds") or "")
        if not m:
            continue
        x1, y1, x2, y2 = map(int, m.groups())
        nodes.append({"text": text, "cx": (x1 + x2) // 2, "cy": (y1 + y2) // 2})
    log("screen %s: %s" % (name, [n["text"] for n in nodes if n["text"]][:25]))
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


def dismiss_system_overlays(name):
    """Android's 'Viewing full screen' toast has a GOT IT button that blocks the dump."""
    nodes = dump(name + "-overlay")
    for _ in range(2):
        got = find(nodes, "GOT IT", "Got it", "فهمت")
        if not got:
            return nodes
        tap(got["cx"], got["cy"], "dismiss system overlay")
        time.sleep(1.5)
        nodes = dump(name + "-overlay2")
    return nodes


def go_home():
    log(adb("shell", "am", "start", "-W", "-n", PKG + "/.ui.HomeActivity").strip())
    time.sleep(3)
    return dump("home-again")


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

log("== launch")
log(adb("shell", "am", "start", "-W", "-n", PKG + "/.ui.HomeActivity").strip())
time.sleep(6)
shot("01-home")
nodes = dismiss_system_overlays("01-home")
shot("01-home")
nodes = dump("01-home")

steps = [("استقبال كشاشة", "02-receiver"), ("تسجيل الشاشة", "03-recorder")]
for label, name in steps:
    node = find(nodes, label)
    if node is None:
        log("label missing on the home screen: %s" % label)
        problems.append("label not found: " + label)
        nodes = go_home()
        node = find(nodes, label)
        if node is None:
            continue
    tap(node["cx"], node["cy"], "label: " + node["text"])
    time.sleep(4)
    nodes = dismiss_system_overlays(name)
    shot(name)
    nodes = dump(name)

    if name == "03-recorder":
        consent = find(nodes, "Start now", "ابدأ الآن", "ابدأ التسجيل", "Start recording")
        if consent:
            tap(consent["cx"], consent["cy"], "consent: " + consent["text"])
            time.sleep(4)
            shot("04-recording")
            dump("04-recording")
        else:
            log("no consent dialog on screen after opening the recorder")
    nodes = go_home()

log("== logcat")
logcat = adb("logcat", "-d", "-v", "threadtime")
with open(os.path.join(OUT, "logcat.txt"), "w", encoding="utf-8") as f:
    f.write(logcat)
crash = [l for l in logcat.splitlines()
         if "FATAL EXCEPTION" in l or "E AndroidRuntime" in l or "beginning of crash" in l
         or "ANR in" in l or "Force finishing" in l or "has died" in l or "Process " + PKG in l]
with open(os.path.join(OUT, "crash.txt"), "w", encoding="utf-8") as f:
    f.write("\n".join(crash) if crash else "no crash lines")
log("crash lines: %d" % len(crash))
for line in crash[:60]:
    log("  " + line)
log("problems: %s" % (problems or "none"))
log("done")
