"""Opens the built app on a Mac with a stand-in for Discord and checks that a
presence is set, survives closing the window, and ends with Cmd Q."""

import json
import os
import pathlib
import shutil
import socket
import struct
import subprocess
import threading
import time

ROOT = pathlib.Path(__file__).resolve().parent.parent
APP = ROOT / "dist/Presence Manager.app/Contents/MacOS/presence-manager"
SHOTS = ROOT / "dist/screenshots"
# Short, because the path of a socket may only have 104 characters.
FOLDER = pathlib.Path("/tmp/presence-manager-check")

activities = []
connected = threading.Event()


def serve(server):
    while True:
        client, _ = server.accept()
        stream = client.makefile("rwb")
        connected.set()
        while len(header := stream.read(8)) == 8:
            opcode, length = struct.unpack("<II", header)
            request = json.loads(stream.read(length))
            if opcode == 0:
                answer = {"evt": "READY", "data": {"user": {"username": "tester"}}}
            else:
                activities.append(request["args"]["activity"])
                answer = {"evt": None, "nonce": request["nonce"]}
            body = json.dumps(answer).encode()
            stream.write(struct.pack("<II", 1, len(body)) + body)
            stream.flush()
        connected.clear()


def wait(what, condition, seconds=30):
    end = time.time() + seconds
    while not condition():
        if time.time() > end:
            raise SystemExit(f"FAILED: {what}")
        time.sleep(0.2)
    print("ok:", what, flush=True)


def shot(name):
    subprocess.run(["screencapture", "-x", SHOTS / f"{name}.png"])


def script(command):
    source = f'tell application "System Events" to tell (first process whose unix id is {app.pid})\n{command}\nend tell'
    result = subprocess.run(["osascript", "-e", source], capture_output=True, text=True, timeout=30)
    if result.returncode:
        raise SystemExit(f"FAILED: {command}: {result.stderr}")
    return result.stdout.strip()


shutil.rmtree(FOLDER, ignore_errors=True)
FOLDER.mkdir()
SHOTS.mkdir(parents=True, exist_ok=True)
profile = {
    "id": 1,
    "title": "Mac check",
    "client_id": "383226320970055681",
    "details": "Checking the Mac app",
    "state": "On a real Mac",
    "large_image": "rust",
    "show_party": True,
    "buttons": [["Example", "https://example.com"], ["", ""]],
}
saved = FOLDER / "profiles.json"
saved.write_text(json.dumps({"profiles": [profile], "restore": True, "active": 1}))

server = socket.socket(socket.AF_UNIX)
server.bind(str(FOLDER / "discord-ipc-0"))
server.listen()
threading.Thread(target=serve, args=[server], daemon=True).start()

env = {**os.environ, "PRESENCE_MANAGER_DIR": str(FOLDER), "XDG_RUNTIME_DIR": str(FOLDER)}
app = subprocess.Popen([APP], env=env)
try:
    wait("the saved presence is set on launch", lambda: activities)
    assert activities[0]["details"] == "Checking the Mac app", activities[0]
    wait("the window opens", lambda: script("count windows") == "1")
    time.sleep(6)
    shot("1-open")

    script('click (first button of window 1 whose subrole is "AXCloseButton")')
    minimized = 'value of attribute "AXMinimized" of window 1'
    wait("closing the window puts it in the Dock", lambda: script(minimized) == "true", 10)
    count = len(activities)
    wait("the presence is kept up while hidden", lambda: len(activities) > count, 40)
    assert app.poll() is None and connected.is_set()
    shot("2-closed")

    script('set value of attribute "AXMinimized" of window 1 to false')
    wait("the window comes back", lambda: script(minimized) == "false", 10)
    time.sleep(2)
    shot("3-back")
    # The timer in the preview, right of the picture. BMP has no timestamp that would differ.
    looks = []
    for name in ["a", "b"]:
        path = FOLDER / f"{name}.bmp"
        subprocess.run(["screencapture", "-x", "-t", "bmp", "-R", "757,60,260,220", path], check=True)
        looks.append(path.read_bytes())
        time.sleep(2)
    wait("the window keeps updating after coming back", lambda: looks[0] != looks[1], 0)

    script('set frontmost to true\ndelay 1\nkeystroke "w" using command down')
    wait("Cmd W puts it in the Dock as well", lambda: script(minimized) == "true", 10)
    script('set value of attribute "AXMinimized" of window 1 to false')
    wait("the window comes back again", lambda: script(minimized) == "false", 10)
    time.sleep(2)

    script('set frontmost to true\ndelay 1\nkeystroke "q" using command down')
    wait("Cmd Q quits the app", lambda: app.poll() is not None, 15)
    wait("quitting ends the presence", lambda: not connected.is_set(), 5)
    assert json.loads(saved.read_text())["active"] == 1, "the presence should be back next time"
    print("All good, exit code", app.returncode)
finally:
    shot("4-end")
    app.kill()
