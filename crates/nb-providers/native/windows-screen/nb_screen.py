"""NB Code Screen for Windows: lets agents see and use a signed-in Windows desktop over SSH.

An SSH session on Windows can't see or touch the desktop, so this file has two halves:

  worker  Runs inside the signed-in session, started at sign-in by the scheduled task. Takes requests
          from a folder only administrators can write to, and answers into another one.
  call    Runs over SSH. Reads one line of JSON on stdin, hands it to the worker (starting it if
          needed), prints the answer.

It opens no network port. It refuses input while the PC is locked, while Windows asks for a password or
for permission, and while a person uses the mouse or keyboard.

A picture has a view_id: pass it with pixels of that picture, or pass "abs": true for screen pixels.
"""
import base64
import ctypes
import ctypes.wintypes as W
import hashlib
import io
import json
import math
import os
import subprocess
import sys
import threading
import time
import traceback
import uuid

def _system_locations():
    if os.name != "nt":
        return r"C:\Windows", r"C:\ProgramData", "test-user"
    system = ctypes.WinDLL("kernel32", use_last_error=True)
    windows = ctypes.create_unicode_buffer(32768)
    if not system.GetWindowsDirectoryW(windows, len(windows)):
        raise ctypes.WinError(ctypes.get_last_error())
    shell = ctypes.WinDLL(os.path.join(windows.value, "System32", "shell32.dll"))
    data = ctypes.create_unicode_buffer(32768)
    if shell.SHGetFolderPathW(None, 0x0023, None, 0, data) != 0:
        raise RuntimeError("cannot resolve the system-owned ProgramData directory")
    return windows.value, data.value, os.getlogin()


WINDOWS_ROOT, DATA_ROOT, LOGIN_USER = _system_locations()
BASE = os.path.join(DATA_ROOT, "NB Code Screen", LOGIN_USER)
QUEUE = os.path.join(BASE, "queue")
OUT = os.path.join(BASE, "out")
CODE_DIR = os.path.dirname(os.path.abspath(__file__))
UIA_FILE = os.path.join(CODE_DIR, "uia.ps1")
POWERSHELL = os.path.join(WINDOWS_ROOT, "System32", "WindowsPowerShell", "v1.0", "powershell.exe")
SCHTASKS = os.path.join(WINDOWS_ROOT, "System32", "schtasks.exe")


def _version():
    """Of everything NB Code brings along, in the order of `FILES` in desk.rs."""
    whole = hashlib.sha256()
    for name in ("nb_screen.py", "uia.ps1", "check_install.py", "runtime-manifest.json"):
        with open(os.path.join(CODE_DIR, name), "rb") as stream:
            whole.update(stream.read())
    return whole.hexdigest()


VERSION = _version()
HEARTBEAT = os.path.join(BASE, "heartbeat")
LOG = os.path.join(BASE, "worker.log")
TASK = "NB Code Screen"
CREATE_NO_WINDOW = 0x08000000
TEXT_INTERVAL = 0.03
INPUT_LOCK = threading.RLock()
VIEW_LOCK = threading.Lock()
LOG_LOCK = threading.Lock()
FRAME_LOCK = threading.Lock()
LAST_FRAME_HASH = None
VIEWS = {}
INPUT_CONTEXT = threading.local()
LAST_INJECTED_TICK = None
LAST_HUMAN_TICK = None
RESTART_LOCK = os.path.join(BASE, "restart.lock")
INPUT_OPS = {"click", "move", "drag", "scroll", "type", "key", "focus"}


def minimal_environment():
    system32 = os.path.join(WINDOWS_ROOT, "System32")
    return {"SystemRoot": WINDOWS_ROOT, "windir": WINDOWS_ROOT,
            "SystemDrive": os.path.splitdrive(WINDOWS_ROOT)[0],
            "ComSpec": os.path.join(system32, "cmd.exe"),
            "TEMP": os.path.join(BASE, "temp"), "TMP": os.path.join(BASE, "temp"),
            "PSMODULEPATH": os.path.join(os.path.dirname(POWERSHELL), "Modules"),
            "PATH": os.pathsep.join([system32, os.path.dirname(POWERSHELL), os.path.join(system32, "Wbem")]),
            "NUMBER_OF_PROCESSORS": str(os.cpu_count() or 1), "PROCESSOR_ARCHITECTURE": "AMD64"}


user32 = ctypes.WinDLL("user32", use_last_error=True) if os.name == "nt" else None
kernel32 = ctypes.WinDLL("kernel32", use_last_error=True) if os.name == "nt" else None
wtsapi32 = ctypes.WinDLL("wtsapi32", use_last_error=True) if os.name == "nt" else None


class WTSINFOEX_LEVEL1_W(ctypes.Structure):
    _fields_ = [("SessionId", W.ULONG), ("SessionState", ctypes.c_int),
                ("SessionFlags", W.LONG), ("WinStationName", W.WCHAR * 33),
                ("UserName", W.WCHAR * 21), ("DomainName", W.WCHAR * 18),
                ("LogonTime", ctypes.c_longlong), ("ConnectTime", ctypes.c_longlong),
                ("DisconnectTime", ctypes.c_longlong), ("LastInputTime", ctypes.c_longlong),
                ("CurrentTime", ctypes.c_longlong), ("IncomingBytes", W.DWORD),
                ("OutgoingBytes", W.DWORD), ("IncomingFrames", W.DWORD),
                ("OutgoingFrames", W.DWORD), ("IncomingCompressedBytes", W.DWORD),
                ("OutgoingCompressedBytes", W.DWORD)]


class WTSINFOEX_LEVEL_W(ctypes.Union):
    _fields_ = [("WTSInfoExLevel1", WTSINFOEX_LEVEL1_W)]


class WTSINFOEXW(ctypes.Structure):
    _fields_ = [("Level", W.DWORD), ("Data", WTSINFOEX_LEVEL_W)]


class WTS_PROCESS_INFOW(ctypes.Structure):
    _fields_ = [("SessionId", W.DWORD), ("ProcessId", W.DWORD),
                ("pProcessName", W.LPWSTR), ("pUserSid", W.LPVOID)]


def _bind_api():
    signatures = [
        (wtsapi32, "WTSQuerySessionInformationW", [W.HANDLE, W.DWORD, ctypes.c_int,
                                                 ctypes.POINTER(W.LPVOID), ctypes.POINTER(W.DWORD)], W.BOOL),
        (wtsapi32, "WTSEnumerateProcessesW", [W.HANDLE, W.DWORD, W.DWORD,
                                            ctypes.POINTER(ctypes.POINTER(WTS_PROCESS_INFOW)),
                                            ctypes.POINTER(W.DWORD)], W.BOOL),
        (wtsapi32, "WTSFreeMemory", [W.LPVOID], None),
        (kernel32, "ProcessIdToSessionId", [W.DWORD, ctypes.POINTER(W.DWORD)], W.BOOL),
        (kernel32, "CreateFileW", [W.LPCWSTR, W.DWORD, W.DWORD, W.LPVOID, W.DWORD, W.DWORD, W.HANDLE], W.HANDLE),
        (kernel32, "OpenProcess", [W.DWORD, W.BOOL, W.DWORD], W.HANDLE),
        (kernel32, "CloseHandle", [W.HANDLE], W.BOOL),
        (kernel32, "QueryFullProcessImageNameW", [W.HANDLE, W.DWORD, W.LPWSTR, ctypes.POINTER(W.DWORD)], W.BOOL),
        (kernel32, "GetTickCount", [], W.DWORD),
        (user32, "WindowFromPoint", [W.POINT], W.HWND),
        (user32, "GetAncestor", [W.HWND, W.UINT], W.HWND),
        (user32, "GetForegroundWindow", [], W.HWND),
        (user32, "SendInput", [W.UINT, W.LPVOID, ctypes.c_int], W.UINT),
        (user32, "GetWindowTextLengthW", [W.HWND], ctypes.c_int),
        (user32, "GetWindowTextW", [W.HWND, W.LPWSTR, ctypes.c_int], ctypes.c_int),
        (user32, "GetWindowThreadProcessId", [W.HWND, ctypes.POINTER(W.DWORD)], W.DWORD),
        (user32, "GetWindowRect", [W.HWND, ctypes.POINTER(W.RECT)], W.BOOL),
        (user32, "IsWindowVisible", [W.HWND], W.BOOL),
        (user32, "IsIconic", [W.HWND], W.BOOL),
        (user32, "ShowWindow", [W.HWND, ctypes.c_int], W.BOOL),
        (user32, "BringWindowToTop", [W.HWND], W.BOOL),
        (user32, "SetForegroundWindow", [W.HWND], W.BOOL),
        (user32, "GetWindow", [W.HWND, W.UINT], W.HWND),
        (user32, "GetClassNameW", [W.HWND, W.LPWSTR, ctypes.c_int], ctypes.c_int),
        (user32, "GetWindowLongW", [W.HWND, ctypes.c_int], W.DWORD),
        (user32, "OpenInputDesktop", [W.DWORD, W.BOOL, W.DWORD], W.HANDLE),
        (user32, "GetUserObjectInformationW", [W.HANDLE, ctypes.c_int, W.LPVOID, W.DWORD, ctypes.POINTER(W.DWORD)], W.BOOL),
        (user32, "CloseDesktop", [W.HANDLE], W.BOOL),
    ]
    for library, name, arguments, result in signatures:
        function = getattr(library, name)
        function.argtypes = arguments
        function.restype = result


if user32 is not None:
    _bind_api()


def _dpi_aware():
    try:
        if user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4)):
            return
    except Exception:
        pass
    try:
        user32.SetProcessDPIAware()
    except Exception:
        pass


# ---------------------------------------------------------------- input ----
ULONG_PTR = ctypes.c_size_t


class MOUSEINPUT(ctypes.Structure):
    _fields_ = [("dx", W.LONG), ("dy", W.LONG), ("mouseData", W.DWORD),
                ("dwFlags", W.DWORD), ("time", W.DWORD), ("dwExtraInfo", ULONG_PTR)]


class KEYBDINPUT(ctypes.Structure):
    _fields_ = [("wVk", W.WORD), ("wScan", W.WORD), ("dwFlags", W.DWORD),
                ("time", W.DWORD), ("dwExtraInfo", ULONG_PTR)]


class HARDWAREINPUT(ctypes.Structure):
    _fields_ = [("uMsg", W.DWORD), ("wParamL", W.WORD), ("wParamH", W.WORD)]


class _INPUTUNION(ctypes.Union):
    _fields_ = [("mi", MOUSEINPUT), ("ki", KEYBDINPUT), ("hi", HARDWAREINPUT)]


class INPUT(ctypes.Structure):
    _fields_ = [("type", W.DWORD), ("u", _INPUTUNION)]


def _send(inputs):
    global LAST_INJECTED_TICK
    _guard_session_input()
    request = getattr(INPUT_CONTEXT, "request", None)
    if request is not None and request_expired(request):
        _release_held_inputs()
        raise TimeoutError("request expired during operation; input stopped")
    baseline = getattr(INPUT_CONTEXT, "tick", None)
    current = _last_input_tick()
    if baseline is not None and current != baseline:
        _release_held_inputs()
        raise RuntimeError("input stopped: someone started to use this PC")
    arr = (INPUT * len(inputs))(*inputs)
    _require_keyboard_foreground()
    n = user32.SendInput(len(inputs), arr, ctypes.sizeof(INPUT))
    receipts = getattr(INPUT_CONTEXT, "send_input", None)
    if receipts is not None:
        receipts.append({"requested": len(inputs), "sent": n})
    held = getattr(INPUT_CONTEXT, "held", {})
    for event in inputs[:n]:
        if event.type == 0:
            for down, up in BTN.values():
                if event.u.mi.dwFlags & down:
                    held[(0, down)] = _mouse(up)
                if event.u.mi.dwFlags & up:
                    held.pop((0, down), None)
        elif event.u.ki.dwFlags & KEYUP:
            held.pop((1, event.u.ki.wVk, event.u.ki.wScan), None)
        elif not event.u.ki.dwFlags & KEYUP:
            held[(1, event.u.ki.wVk, event.u.ki.wScan)] = _key(
                event.u.ki.wVk, event.u.ki.wScan, event.u.ki.dwFlags | KEYUP)
    INPUT_CONTEXT.held = held
    if n != len(inputs):
        error_code = ctypes.get_last_error()
        _release_held_inputs()
        raise RuntimeError(
            f"SendInput short: sent {n}/{len(inputs)} events (error {error_code}): the desktop may be "
            "locked, or a UAC/secure prompt or elevated window has focus")
    LAST_INJECTED_TICK = _last_input_tick()
    if baseline is not None:
        INPUT_CONTEXT.tick = LAST_INJECTED_TICK
    return n


def _release_held_inputs():
    global LAST_INJECTED_TICK
    held = getattr(INPUT_CONTEXT, "held", {})
    if held:
        try:
            _guard_session_input()
        except RuntimeError as error:
            INPUT_CONTEXT.cleanup_error = str(error)
            return
        events = list(held.values())
        array = (INPUT * len(events))(*events)
        sent = user32.SendInput(len(events), array, ctypes.sizeof(INPUT))
        receipts = getattr(INPUT_CONTEXT, "send_input", None)
        if receipts is not None:
            receipts.append({"requested": len(events), "sent": sent, "cleanup": True})
        for identity in list(held)[:sent]:
            del held[identity]
        if sent != len(events):
            raise RuntimeError(f"failed to release injected buttons/modifiers: sent {sent}/{len(events)} ups")
        LAST_INJECTED_TICK = _last_input_tick()


class LASTINPUTINFO(ctypes.Structure):
    _fields_ = [("cbSize", W.UINT), ("dwTime", W.DWORD)]


def _last_input_tick():
    value = LASTINPUTINFO(ctypes.sizeof(LASTINPUTINFO), 0)
    if not user32.GetLastInputInfo(ctypes.byref(value)):
        raise ctypes.WinError(ctypes.get_last_error())
    return value.dwTime


def _observe_human_input(current=None):
    global LAST_HUMAN_TICK
    current = _last_input_tick() if current is None else current
    if current != LAST_INJECTED_TICK:
        LAST_HUMAN_TICK = current
    return LAST_HUMAN_TICK


def _guard_input():
    _guard_session_input()
    current = _last_input_tick()
    human_tick = _observe_human_input(current)
    idle_ms = (kernel32.GetTickCount() - human_tick) & 0xFFFFFFFF if human_tick is not None else 0
    if idle_ms < 20_000:
        raise RuntimeError("input refused: someone used this PC in the last 20 seconds")
    INPUT_CONTEXT.tick = current


def _mouse(flags, data=0):
    i = INPUT(type=0)
    i.u.mi = MOUSEINPUT(0, 0, ctypes.c_ulong(data & 0xFFFFFFFF).value, flags, 0, 0)
    return i


def _key(vk=0, scan=0, flags=0):
    i = INPUT(type=1)
    i.u.ki = KEYBDINPUT(vk, scan, flags, 0, 0)
    return i


KEYUP, UNICODE, EXTENDED = 0x2, 0x4, 0x1
VK = {
    "enter": 0x0D, "return": 0x0D, "tab": 0x09, "esc": 0x1B, "escape": 0x1B,
    "backspace": 0x08, "delete": 0x2E, "del": 0x2E, "insert": 0x2D, "space": 0x20,
    "up": 0x26, "down": 0x28, "left": 0x25, "right": 0x27, "home": 0x24, "end": 0x23,
    "pageup": 0x21, "pgup": 0x21, "pagedown": 0x22, "pgdn": 0x22,
    "ctrl": 0x11, "control": 0x11, "shift": 0x10, "alt": 0x12, "win": 0x5B,
    "menu": 0x5D, "printscreen": 0x2C, "capslock": 0x14,
}
for _n in range(1, 25):
    VK[f"f{_n}"] = 0x6F + _n
EXT_VKS = {0x26, 0x28, 0x25, 0x27, 0x24, 0x23, 0x21, 0x22, 0x2D, 0x2E, 0x5B, 0x5D}


def _vks(name):
    """The keys to hold for one name, with Shift for a character that needs it."""
    name = name.strip().lower()
    if name in VK:
        return [VK[name]]
    if len(name) == 1 and name in "abcdefghijklmnopqrstuvwxyz0123456789":
        return [ord(name.upper())]
    if len(name) == 1:
        r = user32.VkKeyScanW(ord(name))
        if r == -1:
            raise ValueError(f"no key for {name!r}")
        held = [vk for bit, vk in ((1, VK["shift"]), (2, VK["ctrl"]), (4, VK["alt"])) if (r >> 8) & bit]
        return held + [r & 0xFF]
    raise ValueError(f"unknown key {name!r}")


def parse_key_combo(combo):
    if not isinstance(combo, str) or not combo.strip():
        raise ValueError("combo must be a nonempty string")
    return [list(dict.fromkeys(vk for name in part.split("+") for vk in _vks(name))) for part in combo.split()]


def press(combo):
    """combo like 'ctrl+shift+t', 'enter', 'alt+f4'. Several separated by spaces."""
    for vks in parse_key_combo(combo):
        downs = [_key(v, 0, EXTENDED if v in EXT_VKS else 0) for v in vks]
        ups = [_key(v, 0, (EXTENDED if v in EXT_VKS else 0) | KEYUP) for v in reversed(vks)]
        _send(downs + ups)
        time.sleep(0.03)


def type_text(text):
    if not isinstance(text, str):
        raise ValueError("text must be a string")
    typed = 0
    for ch in text:
        if ch == "\n":
            seq = [_key(VK["enter"]), _key(VK["enter"], flags=KEYUP)]
        else:
            units = ch.encode("utf-16-le")
            seq = []
            for offset in range(0, len(units), 2):
                unit = int.from_bytes(units[offset:offset + 2], "little")
                seq += [_key(0, unit, UNICODE), _key(0, unit, UNICODE | KEYUP)]
        _send(seq)
        typed += 1
        INPUT_CONTEXT.typed = typed
        time.sleep(TEXT_INTERVAL)
    return typed


BLOCKED_KEYBOARD_EXES = {"parsecd.exe", "lockapp.exe", "logonui.exe",
                         "credentialuibroker.exe", "consent.exe"}


def _foreground_window():
    hwnd = user32.GetForegroundWindow()
    pid, exe = _proc_name(hwnd) if hwnd else (0, "")
    return {"hwnd": int(hwnd or 0), "pid": pid, "title": _title(hwnd) if hwnd else "", "exe": exe}


def _require_keyboard_foreground():
    target = getattr(INPUT_CONTEXT, "keyboard_target", None)
    if target is None:
        return
    current = _foreground_window()
    if current["exe"].lower() in BLOCKED_KEYBOARD_EXES or not current["exe"]:
        raise RuntimeError(f"keyboard input refused: protected/unknown foreground {current}")
    if current["hwnd"] != target["hwnd"] or current["pid"] != target["pid"] or user32.IsIconic(target["hwnd"]):
        raise RuntimeError(f"keyboard input refused: target hwnd {target['hwnd']} is not foreground; current {current}")
    if user32.GetForegroundWindow() != target["hwnd"]:
        raise RuntimeError("keyboard input refused: foreground changed immediately before SendInput")


def _keyboard_operation(op, args):
    INPUT_CONTEXT.send_input = []
    INPUT_CONTEXT.typed = 0
    foreground = _foreground_window()
    try:
        if args.get("hwnd") is not None:
            selected = _find_window(args["hwnd"])
            if selected["exe"].lower() in BLOCKED_KEYBOARD_EXES:
                raise RuntimeError(f"keyboard input refused: protected target {selected['exe']}")
            if selected["minimized"]:
                raise RuntimeError("keyboard input refused: target hwnd is minimized, not foreground")
            # A dialog of this window that is in front keeps the keys: the last click may have gone there.
            if not _opened_by(foreground["hwnd"], selected["hwnd"]):
                focus(selected["hwnd"])
                foreground = _foreground_window()
            if not _opened_by(foreground["hwnd"], selected["hwnd"]) or foreground["pid"] != selected["pid"]:
                raise RuntimeError("keyboard input refused: target changed while focusing")
        INPUT_CONTEXT.keyboard_target = foreground
        _require_keyboard_foreground()
        if op == "type":
            typed = type_text(args["text"])
            return {"typed": typed, "foreground": foreground, "send_input": INPUT_CONTEXT.send_input}
        press(args["combo"])
        return {"pressed": args["combo"], "foreground": foreground, "send_input": INPUT_CONTEXT.send_input}
    except Exception as error:
        error.result = {"typed": INPUT_CONTEXT.typed, "foreground": foreground,
                        "send_input": INPUT_CONTEXT.send_input}
        raise


# ----------------------------------------------------------------- view ----
def _load_view(view_id=None):
    if not view_id:
        raise ValueError("view_id is required for image-relative coordinates; or pass abs=true")
    with VIEW_LOCK:
        view = VIEWS.get(view_id)
        if not view or view["expires"] <= time.time():
            VIEWS.pop(view_id, None)
            raise ValueError("view_id is unknown or expired; take a new shot")
        return dict(view)


def _save_view(v):
    view_id = uuid.uuid4().hex
    with VIEW_LOCK:
        now = time.time()
        for existing in list(VIEWS):
            if VIEWS[existing]["expires"] <= now:
                del VIEWS[existing]
        while len(VIEWS) >= 64:
            del VIEWS[next(iter(VIEWS))]
        VIEWS[view_id] = {**v, "expires": now + 300}
    return view_id


def _virtual_screen():
    return (user32.GetSystemMetrics(76), user32.GetSystemMetrics(77),
            user32.GetSystemMetrics(78), user32.GetSystemMetrics(79))


def map_coordinates(x, y, view=None, absolute=False):
    if not all(math.isfinite(float(value)) for value in (x, y)):
        raise ValueError("coordinates must be finite")
    if absolute:
        return int(round(x)), int(round(y))
    if not view:
        raise RuntimeError("no current view: take a shot first, or pass abs")
    if tuple(view["screen"]) != tuple(_virtual_screen()):
        raise ValueError("virtual desktop changed; take a new shot")
    if not (0 <= x < view["w"] and 0 <= y < view["h"]):
        raise ValueError("coordinates are outside the captured view")
    return (int(round(view["ox"] + x * view["scale"])),
            int(round(view["oy"] + y * view.get("scale_y", view["scale"]))))


def _to_phys(x, y, absolute=False, view_id=None, hwnd=None):
    """With hwnd, only a place where that window can be reached: a click would land in whatever covers it."""
    px, py = map_coordinates(x, y, _load_view(view_id) if not absolute else None, absolute)
    if hwnd is not None:
        found = _root_at(px, py)
        if not found or not _belongs_to(found, int(hwnd)):
            covering = _title(found) if found else ""
            raise RuntimeError(f"another window ({covering or 'without a title'}) covers this place; "
                               "bring yours to the front with focus_window, then look again")
    return px, py


def shot(width=1600, hwnd=None):
    """The whole desktop, or the part of it where one window is."""
    from PIL import Image, ImageGrab
    screen = _virtual_screen()
    if hwnd is None:
        x, y, w, h = screen
    else:
        selected = _find_window(hwnd)
        if selected["minimized"]:
            raise ValueError("cannot capture a minimized window; restore it first")
        x, y, w, h = selected["rect"]
    img = ImageGrab.grab(bbox=(x, y, x + w, y + h), all_screens=True)
    global LAST_FRAME_HASH
    with FRAME_LOCK:
        # After the display slept, the first picture is the old one.
        if LAST_FRAME_HASH == ((x, y, w, h), hashlib.blake2b(img.tobytes()).digest()):
            time.sleep(0.45)
            img = ImageGrab.grab(bbox=(x, y, x + w, y + h), all_screens=True)
        LAST_FRAME_HASH = ((x, y, w, h), hashlib.blake2b(img.tobytes()).digest())
    size = img.size
    scale = max(1, img.width / int(width))
    if scale > 1:
        img = img.reduce(int(scale)).resize((int(width), max(1, round(img.height / scale))), Image.Resampling.BICUBIC)
    data = io.BytesIO()
    img.convert("RGB").save(data, format="JPEG", quality=80)
    view_id = _save_view({"ox": x, "oy": y, "scale": scale, "scale_y": size[1] / img.height,
                          "w": img.width, "h": img.height, "screen": screen})
    return {"view_id": view_id, "width": img.width, "height": img.height, "scale": scale,
            "physical": [x, y, w, h], **session_lock_state(), "jpeg": base64.b64encode(data.getvalue()).decode("ascii")}


# --------------------------------------------------------------- mouse ----
BTN = {"left": (0x2, 0x4), "right": (0x8, 0x10), "middle": (0x20, 0x40)}


def _root_at(px, py):
    hwnd = user32.WindowFromPoint(W.POINT(px, py))
    return user32.GetAncestor(hwnd, 2) if hwnd else 0


def _opened_by(window, hwnd):
    """Whether this is the window itself or one it opened, such as a dialog."""
    for _ in range(16):
        if not window or window == hwnd:
            return bool(window)
        window = user32.GetWindow(window, 4)  # GW_OWNER
    return False


def _belongs_to(found, hwnd):
    """Whether found is this window, one it opened, or a menu or list of the same program."""
    if _opened_by(found, hwnd):
        return True
    # Menus and lists have no title bar. Not every program names their owner. The desktop and the taskbar have none either.
    popup, caption = 0x80000000, 0x00C00000
    style = user32.GetWindowLongW(found, -16)
    return (bool(style & popup) and style & caption != caption and _proc_name(found)[0] == _proc_name(hwnd)[0]
            and _class_name(found) not in ("Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"))


def _class_name(hwnd):
    name = ctypes.create_unicode_buffer(256)
    user32.GetClassNameW(hwnd, name, len(name))
    return name.value


def move(x, y, absolute=False, view_id=None, hwnd=None):
    px, py = _to_phys(x, y, absolute, view_id, hwnd)
    _move_physical(px, py)
    root = _root_at(px, py)
    return {"physical": [px, py], "window": _title(root) if root else ""}


def _move_physical(px, py):
    vx, vy, width, height = _virtual_screen()
    if not (vx <= px < vx + width and vy <= py < vy + height):
        raise ValueError("coordinates are outside the virtual desktop")
    event = _mouse(0x0001 | 0x8000 | 0x4000)
    event.u.mi.dx = min(65535, int((px - vx + 0.5) * 65536 / width))
    event.u.mi.dy = min(65535, int((py - vy + 0.5) * 65536 / height))
    _send([event])


def click(x, y, button="left", count=1, absolute=False, view_id=None, hwnd=None):
    r = move(x, y, absolute, view_id, hwnd)
    time.sleep(0.05)
    down, up = BTN[button]
    for _ in range(int(count)):
        _send([_mouse(down), _mouse(up)])
        time.sleep(0.06)
    return r


def drag(x1, y1, x2, y2, absolute=False, view_id=None, hwnd=None):
    p1 = _to_phys(x1, y1, absolute, view_id, hwnd)
    p2 = _to_phys(x2, y2, absolute, view_id)
    vx, vy, width, height = _virtual_screen()
    if any(not (vx <= px < vx + width and vy <= py < vy + height) for px, py in (p1, p2)):
        raise ValueError("coordinates are outside the virtual desktop")
    _move_physical(*p1)
    try:
        _send([_mouse(0x2)])
        time.sleep(0.08)
        for step in range(1, 13):
            _move_physical(int(p1[0] + (p2[0] - p1[0]) * step / 12),
                           int(p1[1] + (p2[1] - p1[1]) * step / 12))
            time.sleep(0.02)
    finally:
        _release_held_inputs()
    return {"from": list(p1), "to": list(p2)}


def scroll(x, y, dy=-3, dx=0, absolute=False, view_id=None, hwnd=None):
    r = move(x, y, absolute, view_id, hwnd)
    if dy:
        _send([_mouse(0x800, int(dy) * 120)])
    if dx:
        _send([_mouse(0x1000, int(dx) * 120)])
    return r


# ------------------------------------------------------------- windows ----
WNDENUMPROC = getattr(ctypes, "WINFUNCTYPE", ctypes.CFUNCTYPE)(W.BOOL, W.HWND, W.LPARAM)


def _title(hwnd):
    n = user32.GetWindowTextLengthW(hwnd)
    buf = ctypes.create_unicode_buffer(n + 1)
    user32.GetWindowTextW(hwnd, buf, n + 1)
    return buf.value


def _proc_name(hwnd):
    pid = W.DWORD()
    user32.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
    h = kernel32.OpenProcess(0x1000, False, pid.value)
    if not h:
        return pid.value, ""
    try:
        buf = ctypes.create_unicode_buffer(1024)
        size = W.DWORD(1024)
        kernel32.QueryFullProcessImageNameW(h, 0, buf, ctypes.byref(size))
        return pid.value, os.path.basename(buf.value)
    finally:
        kernel32.CloseHandle(h)


def windows():
    fg = user32.GetForegroundWindow()
    found = []

    def cb(hwnd, _):
        if user32.IsWindowVisible(hwnd):
            t = _title(hwnd)
            if t:
                r = W.RECT()
                user32.GetWindowRect(hwnd, ctypes.byref(r))
                if r.right - r.left > 1 and r.bottom - r.top > 1:
                    pid, exe = _proc_name(hwnd)
                    found.append({"hwnd": int(hwnd), "title": t, "exe": exe, "pid": pid,
                                  "rect": [r.left, r.top, r.right - r.left, r.bottom - r.top],
                                  "minimized": bool(user32.IsIconic(hwnd)),
                                  "foreground": hwnd == fg})
        return True

    user32.EnumWindows(WNDENUMPROC(cb), 0)
    return found


def _find_window(hwnd):
    for window in windows():
        if window["hwnd"] == int(hwnd):
            return window
    raise RuntimeError("that window is closed or hidden")


def focus(hwnd):
    w = _find_window(hwnd)
    hwnd = w["hwnd"]
    if w["minimized"]:
        user32.ShowWindow(hwnd, 9)
    # The window itself knows which of its fields had the focus.
    # Join the foreground thread's input queue so Windows lets us switch.
    fg = user32.GetForegroundWindow()
    me = kernel32.GetCurrentThreadId()
    fg_tid = user32.GetWindowThreadProcessId(fg, None) if fg else 0
    tgt_tid = user32.GetWindowThreadProcessId(hwnd, None)
    attached = [tid for tid in {fg_tid, tgt_tid} - {0, me} if user32.AttachThreadInput(me, tid, True)]
    try:
        user32.BringWindowToTop(hwnd)
        user32.SetForegroundWindow(hwnd)
    finally:
        for tid in attached:
            user32.AttachThreadInput(me, tid, False)
    time.sleep(0.2)
    if user32.GetForegroundWindow() != hwnd:
        raise RuntimeError(f"Windows didn't bring \"{w['title']}\" to the front. It may have a dialog open: look at the whole desktop.")
    return {"hwnd": hwnd, "pid": w["pid"], "title": w["title"], "exe": w["exe"]}


def input_desktop():
    h = user32.OpenInputDesktop(0, False, 0x0001)
    if not h:
        return "secure-or-locked"
    try:
        buf = ctypes.create_unicode_buffer(256)
        need = W.DWORD()
        user32.GetUserObjectInformationW(h, 2, buf, ctypes.sizeof(buf), ctypes.byref(need))
        return buf.value
    finally:
        user32.CloseDesktop(h)


def _wts_session_flags():
    buffer = W.LPVOID()
    size = W.DWORD()
    if wtsapi32 is None:
        return -1
    if not wtsapi32.WTSQuerySessionInformationW(None, 0xFFFFFFFF, 25,
                                               ctypes.byref(buffer), ctypes.byref(size)):
        return -1
    try:
        if not buffer or size.value < ctypes.sizeof(WTSINFOEXW):
            return -1
        value = ctypes.cast(buffer, ctypes.POINTER(WTSINFOEXW)).contents
        return value.Data.WTSInfoExLevel1.SessionFlags if value.Level == 1 else -1
    finally:
        wtsapi32.WTSFreeMemory(buffer)


def _session_process_names():
    session = W.DWORD()
    if kernel32 is None or not kernel32.ProcessIdToSessionId(os.getpid(), ctypes.byref(session)):
        return set()
    processes = ctypes.POINTER(WTS_PROCESS_INFOW)()
    count = W.DWORD()
    if not wtsapi32.WTSEnumerateProcessesW(None, 0, 1, ctypes.byref(processes), ctypes.byref(count)):
        return set()
    try:
        return {(processes[index].pProcessName or "").lower() for index in range(count.value)
                if processes[index].SessionId == session.value}
    finally:
        wtsapi32.WTSFreeMemory(processes)


def _foreground_process_name():
    hwnd = user32.GetForegroundWindow() if user32 is not None else None
    return _proc_name(hwnd)[1].lower() if hwnd else ""


def _decode_session_flags(flags, windows_version):
    if flags not in (0, 1):
        return None
    inverted = windows_version == (6, 1)
    return flags == (1 if inverted else 0)


def session_lock_state():
    version = sys.getwindowsversion()[:2] if os.name == "nt" else None
    locked = _decode_session_flags(_wts_session_flags(), version)
    if locked is not None:
        return {"locked": locked, "lock_source": "WTS"}
    lock_processes = {"lockapp.exe", "logonui.exe"}
    if _session_process_names() & lock_processes:
        return {"locked": True, "lock_source": "session-process"}
    if _foreground_process_name() in lock_processes:
        return {"locked": True, "lock_source": "foreground"}
    return {"locked": False, "lock_source": "secondary-clear"}


def _guard_session_input():
    if session_lock_state()["locked"]:
        raise RuntimeError("session locked: input refused")
    if _foreground_process_name() in {"credentialuibroker.exe", "consent.exe"}:
        raise RuntimeError("credential/consent prompt in foreground: input refused")
    desktop = input_desktop()
    if desktop.lower() != "default":
        raise RuntimeError(f"input refused on locked/secure desktop ({desktop})")


# -------------------------------------------------------- UI Automation ----
def uia(hwnd=None, max=250, timeout=90):
    timeout = _positive_timeout(timeout)
    window = "" if hwnd is None else str(_find_window(hwnd)["hwnd"])
    process = subprocess.Popen(
        [POWERSHELL, "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", UIA_FILE,
         "-Window", window, "-Max", str(int(max))],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, encoding="utf-8",
        errors="replace", creationflags=CREATE_NO_WINDOW, cwd=CODE_DIR,
        env=minimal_environment())
    try:
        stdout, stderr = process.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        process.kill()
        process.communicate()
        raise TimeoutError(f"UI Automation timed out after {timeout:g}s; PowerShell child {process.pid} terminated") from None
    if process.returncode != 0:
        raise RuntimeError("UI Automation failed: " + (stderr or stdout)[-800:])
    return json.loads(stdout.strip().lstrip("\ufeff") or "[]")


# -------------------------------------------------------------- worker ----
def _log(msg):
    try:
        with LOG_LOCK:
            if os.path.exists(LOG) and os.path.getsize(LOG) >= 1_000_000:
                os.replace(LOG, LOG + ".1")
            with open(LOG, "a", encoding="utf-8") as f:
                f.write(time.strftime("%Y-%m-%dT%H:%M:%S ") + msg + "\n")
    except Exception:
        pass


def handle(req):
    op = req.get("op")
    a = req.get("args", {})
    absolute = bool(a.get("abs"))
    if op == "ping":
        return {"pid": os.getpid(), "screen": _virtual_screen(), **session_lock_state(), "version": VERSION}
    if op == "shot":
        return shot(a.get("width", 1600), a.get("hwnd"))
    if op == "click":
        return click(a["x"], a["y"], a.get("button", "left"), a.get("count", 1), absolute, a.get("view_id"), a.get("hwnd"))
    if op == "move":
        return move(a["x"], a["y"], absolute, a.get("view_id"), a.get("hwnd"))
    if op == "drag":
        return drag(a["x1"], a["y1"], a["x2"], a["y2"], absolute, a.get("view_id"), a.get("hwnd"))
    if op == "scroll":
        return scroll(a["x"], a["y"], a.get("dy", -3), a.get("dx", 0), absolute, a.get("view_id"), a.get("hwnd"))
    if op in ("type", "key"):
        return _keyboard_operation(op, a)
    if op == "windows":
        return windows()
    if op == "focus":
        return focus(a["hwnd"])
    if op == "uia":
        return uia(a.get("hwnd"), a.get("max", 250), a.get("timeout", 90))
    raise ValueError(f"unknown op {op!r}")


def _positive_timeout(value):
    timeout = float(value)
    if not math.isfinite(timeout) or timeout <= 0:
        raise ValueError("timeout must be a positive finite number")
    return timeout


def request_timeout(req):
    default = 60
    if req.get("op") == "uia":
        default = _positive_timeout(req.get("args", {}).get("timeout", 90)) + 10
    return _positive_timeout(req.get("timeout", default))


def request_expired(req, now=None, queued_at=None):
    now = time.time() if now is None else now
    created = float(req.get("created", req.get("_queued_at", queued_at if queued_at is not None else now)))
    if not math.isfinite(created):
        raise ValueError("request timestamp must be finite")
    expires = float(req.get("expires", created + request_timeout(req)))
    if not math.isfinite(expires) or expires < created:
        raise ValueError("request expiry must be finite and not before creation")
    return now >= min(expires, created + request_timeout(req))


def _write_json(path, value):
    temporary = path + "." + uuid.uuid4().hex + ".tmp"
    try:
        with open(temporary, "w", encoding="utf-8") as stream:
            json.dump(value, stream)
        deadline = time.monotonic() + 1
        while True:
            try:
                os.replace(temporary, path)
                break
            except PermissionError:
                if time.monotonic() >= deadline:
                    raise
                time.sleep(0.02)
    finally:
        if os.path.exists(temporary):
            os.remove(temporary)


def _prune_out(now=None):
    now = time.time() if now is None else now
    for name in os.listdir(OUT):
        path = os.path.join(OUT, name)
        try:
            if name.endswith((".json", ".tmp")) and os.path.getmtime(path) < now - 120:
                os.remove(path)
        except OSError:
            pass


def _execute_request(req, name):
    started = time.perf_counter()
    try:
        if not isinstance(req, dict) or not isinstance(req.get("args", {}), dict):
            raise ValueError("request and args must be JSON objects")
        if request_expired(req):
            raise TimeoutError("request expired in queue; not executed")
        if req.get("op") in INPUT_OPS:
            created = float(req.get("created", req.get("_queued_at", time.time())))
            remaining = min(float(req.get("expires", created + request_timeout(req))),
                            created + request_timeout(req)) - time.time()
            if not INPUT_LOCK.acquire(timeout=max(0, remaining)):
                raise TimeoutError("request expired waiting for input lock; not executed")
            try:
                if request_expired(req):
                    raise TimeoutError("request expired waiting for input lock; not executed")
                INPUT_CONTEXT.request = req
                _guard_input()
                result = handle(req)
            finally:
                try:
                    _release_held_inputs()
                    if getattr(INPUT_CONTEXT, "held", {}):
                        cleanup_error = RuntimeError("input cleanup incomplete: " + getattr(INPUT_CONTEXT, "cleanup_error", "key-up injection failed"))
                        cleanup_error.result = {"typed": getattr(INPUT_CONTEXT, "typed", 0),
                                                "foreground": getattr(INPUT_CONTEXT, "keyboard_target", None),
                                                "send_input": getattr(INPUT_CONTEXT, "send_input", []),
                                                "pending_key_ups": len(INPUT_CONTEXT.held)}
                        raise cleanup_error
                finally:
                    INPUT_CONTEXT.__dict__.clear()
                    INPUT_LOCK.release()
        else:
            result = handle(req)
        response = {"ok": True, "result": result}
    except Exception as error:
        response = {"ok": False, "error": str(error), "trace": traceback.format_exc()[-1500:]}
        if hasattr(error, "result"):
            response["result"] = error.result
        elif isinstance(req, dict) and req.get("op") in ("type", "key"):
            try:
                foreground = _foreground_window()
            except Exception:
                foreground = {"hwnd": None, "pid": None, "title": None, "exe": None}
            response["result"] = {"typed": 0, "send_input": [], "foreground": foreground}
        _log(f"request {name} failed: {type(error).__name__}: {error}")
    response["ms"] = int((time.perf_counter() - started) * 1000)
    try:
        _write_json(os.path.join(OUT, name), response)
    except Exception as error:
        _log(f"result {name} could not be written: {error}")


def _heartbeat_loop():
    while True:
        try:
            _write_json(HEARTBEAT, {"timestamp": time.time(), "pid": os.getpid()})
        except OSError as error:
            _log(f"heartbeat failed: {error}")
        time.sleep(2)


def _worker_lock():
    handle = kernel32.CreateFileW(os.path.join(BASE, "worker.lock"), 0xC0000000, 0, None, 4, 0x80, None)
    if handle == W.HANDLE(-1).value:
        error = ctypes.get_last_error()
        if error in (32, 33):
            return None
        raise ctypes.WinError(error)
    return handle


def worker():
    _dpi_aware()
    worker_lock = _worker_lock()
    if worker_lock is None:
        return
    _log(f"worker start pid={os.getpid()}")
    threading.Thread(target=_heartbeat_loop, daemon=True, name="heartbeat").start()
    last_prune = 0
    while True:
        now = time.time()
        if now - last_prune > 30:
            _prune_out(now)
            last_prune = now
        try:
            names = sorted(n for n in os.listdir(QUEUE) if n.endswith(".json"))
        except Exception:
            names = []
        for n in names:
            src = os.path.join(QUEUE, n)
            try:
                with open(src, encoding="utf-8") as f:
                    req = json.load(f)
                if not isinstance(req, dict):
                    raise ValueError("request must be a JSON object")
                req.setdefault("_queued_at", os.path.getmtime(src))
                req.setdefault("created", req["_queued_at"])
                req.setdefault("expires", float(req["created"]) + request_timeout(req))
                os.remove(src)
            except (json.JSONDecodeError, ValueError) as error:
                _write_json(os.path.join(OUT, n), {"ok": False, "error": str(error), "ms": 0})
                os.remove(src)
                continue
            except OSError:
                continue
            threading.Thread(target=_execute_request, args=(req, n), daemon=True).start()
        time.sleep(0.08)
    kernel32.CloseHandle(worker_lock)


# ---------------------------------------------------------------- call ----
def _alive():
    try:
        with open(HEARTBEAT, encoding="utf-8") as stream:
            beat = json.load(stream)
        return 0 <= time.time() - float(beat["timestamp"]) < 10
    except Exception:
        return False


def _ensure_worker(expires=None):
    if _alive():
        return True
    deadline = time.monotonic() + min(25, max(0, expires - time.time()) if expires is not None else 25)
    while time.monotonic() < deadline:
        try:
            os.mkdir(RESTART_LOCK)
        except FileExistsError:
            try:
                if time.time() - os.path.getmtime(RESTART_LOCK) > 30:
                    os.rmdir(RESTART_LOCK)
            except OSError:
                pass
            if _alive():
                return True
            time.sleep(0.2)
            continue
        try:
            if _alive():
                return True
            if os.path.exists(HEARTBEAT):
                subprocess.run([SCHTASKS, "/end", "/tn", TASK], capture_output=True,
                               timeout=max(0.01, min(10, deadline - time.monotonic())),
                               creationflags=CREATE_NO_WINDOW, env=minimal_environment())
            if time.monotonic() >= deadline:
                return False
            subprocess.run([SCHTASKS, "/run", "/tn", TASK], capture_output=True,
                           timeout=max(0.01, min(10, deadline - time.monotonic())),
                           creationflags=CREATE_NO_WINDOW, env=minimal_environment())
            while time.monotonic() < deadline:
                if _alive():
                    return True
                time.sleep(0.2)
            return False
        finally:
            os.rmdir(RESTART_LOCK)
    return False


def call():
    try:
        req = json.loads(sys.stdin.buffer.readline())
        if not isinstance(req, dict) or not isinstance(req.get("args", {}), dict):
            raise ValueError("request and args must be JSON objects")
        timeout = request_timeout(req)
        req["created"] = time.time()
        req["expires"] = req["created"] + timeout
        req["timeout"] = timeout
    except (ValueError, TypeError) as error:
        print(json.dumps({"ok": False, "error": str(error)}))
        return 1
    try:
        # Only the installer creates these folders, because it keeps everyone else out of them.
        os.listdir(QUEUE)
    except OSError as error:
        why = "this SSH account is not an administrator of the PC" if isinstance(error, PermissionError) else "its folders are gone. Set it up again"
        print(json.dumps({"ok": False, "error": why}))
        return 2
    try:
        if not _ensure_worker(req["expires"]):
            raise RuntimeError("nobody is signed in to this PC, or NB Code Screen could not start")
    except (OSError, RuntimeError, subprocess.TimeoutExpired) as error:
        print(json.dumps({"ok": False, "error": str(error)}))
        return 2
    rid = time.strftime("%Y%m%dT%H%M%SZ", time.gmtime()) + "-" + uuid.uuid4().hex[:8] + ".json"
    if request_expired(req):
        print(json.dumps({"ok": False, "error": "request expired starting worker; not queued"}))
        return 3
    _write_json(os.path.join(QUEUE, rid), req)
    out = os.path.join(OUT, rid)
    deadline = time.monotonic() + max(0, req["expires"] - time.time())
    while time.monotonic() < deadline:
        if os.path.exists(out):
            try:
                with open(out, encoding="utf-8") as f:
                    data = f.read()
                response = json.loads(data)
            except (PermissionError, FileNotFoundError, json.JSONDecodeError):
                time.sleep(0.02)
                continue
            _unlink_retry(out)
            sys.stdout.buffer.write(data.encode("utf-8") + b"\n")
            return 0 if response.get("ok") else 1
        time.sleep(0.05)
    print(json.dumps({"ok": False, "error": "timed out waiting for the worker"}))
    _unlink_retry(os.path.join(QUEUE, rid))
    return 3


def _unlink_retry(path):
    deadline = time.monotonic() + 1
    while True:
        try:
            os.remove(path)
            return True
        except FileNotFoundError:
            return True
        except PermissionError:
            if time.monotonic() >= deadline:
                print("warning: result cleanup is temporarily blocked; worker retention cleanup will retry", file=sys.stderr)
                return False
            time.sleep(0.02)


if __name__ == "__main__":
    mode = sys.argv[1] if len(sys.argv) > 1 else "worker"
    if mode == "call":
        sys.exit(call())
    worker()
