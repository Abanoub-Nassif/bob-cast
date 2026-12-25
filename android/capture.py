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


def focus():
    for line in adb("shell", "dumpsys", "window").splitlines():
        if "mCurrentFocus" in line:
            log("focus: " + line.strip())
            return line
    return ""


log("== device")
log(adb("shell", "getprop", "ro.build.version.sdk").strip())
adb("shell", "wm", "size", "720x1600")
adb("shell", "wm", "density", "320")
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
time.sleep(8)
focus()
shot("01-home")
nodes = dump("01-home")

labels = [("استقبال كشاشة", "02-receiver", ".ui.ReceiverActivity"),
          ("تسجيل الشاشة", "03-recorder", ".ui.RecorderActivity")]
menu_shot_done = False
for label, name, activity in labels:
    node = find(nodes, label)
    if node is None:
        if not menu_shot_done:
            log("labels are not on the home screen, opening the menu")
            menu = find(nodes, "menu", "Menu", "navigation", "Navigation", "drawer", "Drawer", "المزيد", "القائمة", "الإعدادات")
            if menu:
                tap(menu["cx"], menu["cy"], "menu: " + menu["text"])
            else:
                tap(680, 100, "top-start corner")
            time.sleep(1.5)
            shot("01b-menu")
            nodes = dump("01b-menu")
            menu_shot_done = True
            node = find(nodes, label)
    if node is None:
        log("label missing: %s, starting its activity directly" % label)
        problems.append("label not tappable: " + label)
        log(adb("shell", "am", "start", "-W", "-n", PKG + "/" + activity).strip())
        time.sleep(4)
    else:
        tap(node["cx"], node["cy"], "label: " + node["text"])
        time.sleep(3)
    focus()
    shot(name)
    after = dump(name)

    if name == "03-recorder":
        consent = find(after, "Start now", "ابدأ الآن", "ابدأ التسجيل", "Cast", "ابدأ")
        if consent:
            tap(consent["cx"], consent["cy"], "consent: " + consent["text"])
            time.sleep(4)
            focus()
            shot("04-recording")

    adb("shell", "input", "keyevent", "KEYCODE_BACK")
    time.sleep(2)
    nodes = dump(name + "-back")

log("== logcat")
logcat = adb("logcat", "-d", "-v", "threadtime")
with open(os.path.join(OUT, "logcat.txt"), "w", encoding="utf-8") as f:
    f.write(logcat)
crash = [l for l in logcat.splitlines()
         if "FATAL EXCEPTION" in l or "AndroidRuntime" in l or "beginning of crash" in l
         or ("E ActivityManager" in l and PKG in l)]
with open(os.path.join(OUT, "crash.txt"), "w", encoding="utf-8") as f:
    f.write("\n".join(crash) if crash else "no crash lines")
log("crash lines: %d" % len(crash))
for line in crash[:60]:
    log("  " + line)
log("problems: %s" % (problems or "none"))
log("done")
