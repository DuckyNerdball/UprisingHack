"""With the preview running and default bindings, verify an Android virtual pad."""
import pathlib
import re
import subprocess
import sys
import time

serial = sys.argv[1]
if not re.fullmatch(r"emulator-\d+", serial):
    raise SystemExit("Pass the serial of the Android test emulator")


def adb(*args):
    return subprocess.check_output(["adb", "-s", serial, *args], text=True)


def logs():
    return adb("logcat", "-d", "-s", "ZakuroPreview")


fixture = pathlib.Path(__file__).with_name("gamepad.json")
remote = "/data/local/tmp/zakuro-pad.json"
adb("push", str(fixture), remote)
before = set(logs().splitlines())
adb("shell", "uinput", remote)
time.sleep(1)
added = [line for line in logs().splitlines() if line not in before]
assert any("Controller connected Android test gamepad" in line for line in added), added
assert any("Input frame " in line and "buttons=1 " in line for line in added), added
print("Virtual controller connected and A reached the game loop")
