"""Tests for nb_screen.py. They run on any system: what belongs to Windows is replaced or skipped."""
import ctypes
import importlib.util
import io
import json
import os
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import Mock, patch

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import nb_screen

if os.name != "nt":
    ctypes.get_last_error = lambda: 0
HAS_PILLOW = importlib.util.find_spec("PIL") is not None


def stdin(text):
    return Mock(buffer=io.BytesIO(text.encode()))


class CoordinateTests(unittest.TestCase):
    def setUp(self):
        screen = patch.object(nb_screen, "_virtual_screen", return_value=(-1920, 0, 3840, 2160))
        screen.start()
        self.addCleanup(screen.stop)

    def test_absolute_without_view(self):
        self.assertEqual(nb_screen.map_coordinates(-120.6, 300.2, absolute=True), (-121, 300))

    def test_scaled_with_negative_origin(self):
        view = {"ox": -1920, "oy": 100, "scale": 2.4, "w": 1600, "h": 900, "screen": nb_screen._virtual_screen()}
        self.assertEqual(nb_screen.map_coordinates(100, 50, view), (-1680, 220))

    def test_rounded_height_has_independent_scale(self):
        view = {"ox": 10, "oy": 20, "scale": 2, "scale_y": 3, "w": 100, "h": 100, "screen": nb_screen._virtual_screen()}
        self.assertEqual(nb_screen.map_coordinates(5, 7, view), (20, 41))

    def test_missing_view_fails(self):
        with self.assertRaisesRegex(RuntimeError, "no current view"):
            nb_screen.map_coordinates(1, 2)

    def test_image_relative_input_requires_view_id(self):
        with self.assertRaisesRegex(ValueError, "view_id is required"):
            nb_screen._to_phys(1, 2)

    def test_independent_views_and_expiry(self):
        with patch.object(nb_screen, "VIEWS", {}):
            first = nb_screen._save_view({"ox": 0, "oy": 0, "scale": 2, "w": 100, "h": 100, "screen": nb_screen._virtual_screen()})
            second = nb_screen._save_view({"ox": -100, "oy": 20, "scale": 1, "w": 100, "h": 100, "screen": nb_screen._virtual_screen()})
            self.assertEqual(nb_screen._to_phys(10, 10, view_id=first), (20, 20))
            self.assertEqual(nb_screen._to_phys(10, 10, view_id=second), (-90, 30))
            with patch.object(nb_screen.time, "time", return_value=time.time() + 301):
                with self.assertRaisesRegex(ValueError, "expired"):
                    nb_screen._to_phys(1, 1, view_id=first)


class KeyComboTests(unittest.TestCase):
    def test_combo_and_sequence(self):
        self.assertEqual(nb_screen.parse_key_combo("CTRL+shift+t enter alt+f4"),
                         [[0x11, 0x10, ord("T")], [0x0D], [0x12, 0x73]])

    def test_aliases_and_digits(self):
        self.assertEqual(nb_screen.parse_key_combo("control+1 win+left pgdn"),
                         [[0x11, ord("1")], [0x5B, 0x25], [0x22]])

    def test_a_character_above_another_comes_with_shift(self):
        keyboard = Mock(VkKeyScanW=Mock(return_value=0x01BF))
        with patch.object(nb_screen, "user32", keyboard):
            self.assertEqual(nb_screen.parse_key_combo("? ctrl+shift+?"), [[0x10, 0xBF], [0x11, 0x10, 0xBF]])

    def test_invalid_combos_send_nothing(self):
        for combo in ("", " ", "ctrl++a", "notakey", "enter notakey"):
            with self.subTest(combo=combo), patch.object(nb_screen, "_send") as send:
                with self.assertRaises(ValueError):
                    nb_screen.press(combo)
                send.assert_not_called()


class ExpiryTests(unittest.TestCase):
    def test_request_age_and_boundary(self):
        request = {"_queued_at": 100, "timeout": 10}
        self.assertFalse(nb_screen.request_expired(request, now=109.99))
        self.assertTrue(nb_screen.request_expired(request, now=110))

    def test_explicit_created_and_expires(self):
        request = {"created": 100, "expires": 105, "timeout": 10}
        self.assertFalse(nb_screen.request_expired(request, now=104.9))
        self.assertTrue(nb_screen.request_expired(request, now=105))

    def test_legacy_queue_mtime(self):
        self.assertTrue(nb_screen.request_expired({"op": "ping"}, now=161, queued_at=100))

    def test_uia_default_encloses_child_timeout(self):
        self.assertEqual(nb_screen.request_timeout({"op": "uia"}), 100)
        self.assertEqual(nb_screen.request_timeout({"op": "uia", "args": {"timeout": 2}}), 12)
        self.assertEqual(nb_screen.request_timeout({"op": "uia", "timeout": 4}), 4)

    def test_invalid_timeouts(self):
        for timeout in (0, -1, "nan", "inf", "bad"):
            with self.subTest(timeout=timeout), self.assertRaises(ValueError):
                nb_screen.request_timeout({"timeout": timeout})

    def test_expired_input_is_not_executed(self):
        with tempfile.TemporaryDirectory() as directory, patch.object(nb_screen, "OUT", directory), \
                patch.object(nb_screen, "_log"), patch.object(nb_screen, "handle") as handle:
            nb_screen._execute_request({"op": "click", "_queued_at": 1, "timeout": 1}, "old.json")
            result = json.loads(Path(directory, "old.json").read_text())
            self.assertFalse(result["ok"])
            self.assertIn("expired", result["error"])
            handle.assert_not_called()

    def test_input_expires_while_waiting_for_lock(self):
        lock = threading.Lock()
        lock.acquire()
        try:
            with tempfile.TemporaryDirectory() as directory, patch.object(nb_screen, "OUT", directory), \
                    patch.object(nb_screen, "INPUT_LOCK", lock), patch.object(nb_screen, "_log"), \
                    patch.object(nb_screen, "handle") as handle:
                request = {"op": "click", "_queued_at": time.time(), "timeout": 0.03}
                nb_screen._execute_request(request, "blocked.json")
                result = json.loads(Path(directory, "blocked.json").read_text())
                self.assertIn("input lock", result["error"])
                handle.assert_not_called()
        finally:
            lock.release()


class WorkerTests(unittest.TestCase):
    def setUp(self):
        for name, value in [("session_lock_state", {"locked": False, "lock_source": "WTS"}),
                            ("_foreground_process_name", "")]:
            mocked = patch.object(nb_screen, name, return_value=value)
            mocked.start()
            self.addCleanup(mocked.stop)

    def test_slow_request_does_not_hold_up_ping(self):
        entered = threading.Event()
        release = threading.Event()

        def handler(request):
            if request["op"] == "uia":
                entered.set()
                release.wait(2)
            return request["op"]

        with tempfile.TemporaryDirectory() as directory, patch.object(nb_screen, "OUT", directory), \
                patch.object(nb_screen, "handle", side_effect=handler):
            slow = threading.Thread(target=nb_screen._execute_request,
                                    args=({"op": "uia", "_queued_at": time.time()}, "slow.json"))
            slow.start()
            try:
                self.assertTrue(entered.wait(1))
                nb_screen._execute_request({"op": "ping", "_queued_at": time.time()}, "quick.json")
                self.assertTrue(Path(directory, "quick.json").exists())
                self.assertFalse(Path(directory, "slow.json").exists())
            finally:
                release.set()
                slow.join(2)

    def test_input_operations_are_serialized(self):
        active = 0
        peak = 0

        def handler(request):
            nonlocal active, peak
            active += 1
            peak = max(active, peak)
            time.sleep(0.02)
            active -= 1
            return {}

        with tempfile.TemporaryDirectory() as directory, patch.object(nb_screen, "OUT", directory), \
                patch.object(nb_screen, "handle", side_effect=handler), patch.object(nb_screen, "_guard_input"), \
                ThreadPoolExecutor(4) as executor:
            requests = [executor.submit(nb_screen._execute_request,
                                        {"op": "move", "_queued_at": time.time()}, f"{index}.json")
                        for index in range(4)]
            for request in requests:
                request.result()
            self.assertEqual(peak, 1)

    def test_uia_timeout_kills_and_reaps_child(self):
        process = Mock(pid=123)
        process.communicate.side_effect = [subprocess.TimeoutExpired("powershell", 0.2), ("", "")]
        with patch.object(nb_screen.subprocess, "Popen", return_value=process):
            with self.assertRaisesRegex(TimeoutError, "child 123 terminated"):
                nb_screen.uia(timeout=0.2)
        process.kill.assert_called_once()
        self.assertEqual(process.communicate.call_count, 2)
        self.assertEqual(process.communicate.call_args_list[0].kwargs, {"timeout": 0.2})

    def test_out_pruning_preserves_recent_and_unrelated_files(self):
        with tempfile.TemporaryDirectory() as directory, patch.object(nb_screen, "OUT", directory):
            for name in ("old.json", "new.json", "unrelated.txt"):
                Path(directory, name).touch()
            os.utime(Path(directory, "old.json"), (1, 1))
            os.utime(Path(directory, "unrelated.txt"), (1, 1))
            nb_screen._prune_out()
            self.assertFalse(Path(directory, "old.json").exists())
            self.assertTrue(Path(directory, "new.json").exists())
            self.assertTrue(Path(directory, "unrelated.txt").exists())

    def test_log_rotation_is_bounded(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory, "worker.log")
            path.write_text("x" * 1_000_000)
            with patch.object(nb_screen, "LOG", str(path)):
                nb_screen._log("test")
            self.assertLess(path.stat().st_size, 100)
            self.assertEqual(Path(str(path) + ".1").stat().st_size, 1_000_000)

    def test_the_lock_screen_gets_no_input(self):
        with patch.object(nb_screen, "input_desktop", return_value="secure-or-locked"):
            with self.assertRaisesRegex(RuntimeError, "locked/secure"):
                nb_screen._guard_input()

    def test_unlink_retries_sharing_violation(self):
        with patch.object(nb_screen.os, "remove", side_effect=[PermissionError(), None]) as remove, \
                patch.object(nb_screen.time, "sleep"):
            self.assertTrue(nb_screen._unlink_retry("result.json"))
            self.assertEqual(remove.call_count, 2)

    def test_call_retries_locked_response_and_deletes_it(self):
        with tempfile.TemporaryDirectory() as directory:
            queue = Path(directory, "queue")
            out = Path(directory, "out")
            queue.mkdir()
            out.mkdir()
            stdout = Mock()
            real_open = open
            blocked = True

            def enqueue(path, value):
                self.assertIn("created", value)
                self.assertIn("expires", value)
                (out / Path(path).name).write_text('{"ok":true,"result":{}}')

            def read_file(path, *arguments, **keywords):
                nonlocal blocked
                if str(path).startswith(str(out)) and blocked:
                    blocked = False
                    raise PermissionError("transient scanner lock")
                return real_open(path, *arguments, **keywords)

            with patch.object(nb_screen, "QUEUE", str(queue)), patch.object(nb_screen, "OUT", str(out)), \
                    patch.object(nb_screen, "_ensure_worker", return_value=True), \
                    patch.object(nb_screen, "_write_json", side_effect=enqueue), \
                    patch.object(nb_screen.sys, "stdin", stdin('{"op":"ping"}')), \
                    patch.object(nb_screen.sys, "stdout", stdout), patch("builtins.open", side_effect=read_file):
                self.assertEqual(nb_screen.call(), 0)
            self.assertFalse(blocked)
            self.assertEqual(list(out.iterdir()), [])
            stdout.buffer.write.assert_called_once()


class InputBatchTests(unittest.TestCase):
    def setUp(self):
        for name, value in [("INPUT_CONTEXT", threading.local()), ("user32", Mock())]:
            mocked = patch.object(nb_screen, name, value)
            mocked.start()
            self.addCleanup(mocked.stop)
        for name in ("_guard_session_input", "_last_input_tick"):
            mocked = patch.object(nb_screen, name, return_value=1)
            mocked.start()
            self.addCleanup(mocked.stop)
        mocked = patch.object(nb_screen.time, "sleep")
        mocked.start()
        self.addCleanup(mocked.stop)
        nb_screen.user32.SendInput.side_effect = lambda count, *_: count

    def test_each_character_and_surrogate_pair_is_one_call(self):
        self.assertEqual(nb_screen.type_text("a |\U0001f642\n"), 5)
        calls = nb_screen.user32.SendInput.call_args_list
        self.assertEqual([call.args[0] for call in calls], [2, 2, 2, 4, 2])
        for call in calls:
            count, array, size = call.args
            self.assertEqual(size, ctypes.sizeof(nb_screen.INPUT))
            for offset in range(0, count, 2):
                self.assertFalse(array[offset].u.ki.dwFlags & nb_screen.KEYUP)
                self.assertTrue(array[offset + 1].u.ki.dwFlags & nb_screen.KEYUP)
                self.assertEqual(array[offset].u.ki.wScan, array[offset + 1].u.ki.wScan)
        self.assertEqual(nb_screen.INPUT_CONTEXT.held, {})
        nb_screen.time.sleep.assert_called_with(nb_screen.TEXT_INTERVAL)
        self.assertGreaterEqual(nb_screen.TEXT_INTERVAL, .03)

    def test_short_send_reports_actual_events_and_releases_only_accepted_down(self):
        nb_screen.INPUT_CONTEXT.send_input = []
        nb_screen.user32.SendInput.side_effect = [1, 1]
        with self.assertRaisesRegex(RuntimeError, "sent 1/4"):
            nb_screen._send([nb_screen._key(17), nb_screen._key(65), nb_screen._key(65, flags=nb_screen.KEYUP),
                         nb_screen._key(17, flags=nb_screen.KEYUP)])
        self.assertEqual(nb_screen.INPUT_CONTEXT.send_input[0], {"requested": 4, "sent": 1})
        release = nb_screen.user32.SendInput.call_args.args
        self.assertEqual(release[0], 1)
        self.assertEqual(release[1][0].u.ki.wVk, 17)
        self.assertTrue(release[1][0].u.ki.dwFlags & nb_screen.KEYUP)
        self.assertEqual(nb_screen.INPUT_CONTEXT.held, {})

    def test_abort_between_characters_has_no_held_key(self):
        with patch.object(nb_screen, "_require_keyboard_foreground", side_effect=[None, RuntimeError("foreground changed")]):
            with self.assertRaisesRegex(RuntimeError, "foreground changed"):
                nb_screen.type_text("ab")
        self.assertEqual(nb_screen.INPUT_CONTEXT.typed, 1)
        self.assertEqual(nb_screen.INPUT_CONTEXT.held, {})
        self.assertEqual(nb_screen.user32.SendInput.call_count, 1)

    def test_zero_send_is_failure_not_requested_length(self):
        nb_screen.user32.SendInput.return_value = 0
        nb_screen.user32.SendInput.side_effect = None
        foreground = {"hwnd": 11, "pid": 1, "exe": "notepad.exe", "title": "ours"}
        with patch.object(nb_screen, "_foreground_window", return_value=foreground), \
                patch.object(nb_screen, "_require_keyboard_foreground"):
            with self.assertRaises(RuntimeError) as failure:
                nb_screen._keyboard_operation("type", {"text": "abc"})
        self.assertEqual(failure.exception.result["typed"], 0)
        self.assertEqual(failure.exception.result["send_input"], [{"requested": 2, "sent": 0}])

    def test_password_and_permission_windows_get_no_keys(self):
        for executable in nb_screen.BLOCKED_KEYBOARD_EXES:
            foreground = {"hwnd": 11, "pid": 1, "exe": executable.upper(), "title": "protected"}
            with self.subTest(executable=executable), patch.object(nb_screen, "_foreground_window", return_value=foreground):
                with self.assertRaisesRegex(RuntimeError, "protected"):
                    nb_screen._keyboard_operation("type", {"text": "no"})
        nb_screen.user32.SendInput.assert_not_called()

    def test_foreground_checked_again_immediately_before_send(self):
        target = {"hwnd": 11, "pid": 1, "exe": "notepad.exe", "title": "ours"}
        nb_screen.INPUT_CONTEXT.keyboard_target = target
        nb_screen.user32.IsIconic.return_value = False
        nb_screen.user32.GetForegroundWindow.return_value = 99
        with patch.object(nb_screen, "_foreground_window", return_value=target):
            with self.assertRaisesRegex(RuntimeError, "immediately"):
                nb_screen._send([nb_screen._key(65), nb_screen._key(65, flags=nb_screen.KEYUP)])
        nb_screen.user32.SendInput.assert_not_called()

    def test_minimized_explicit_target_refuses_without_focus_or_input(self):
        selected = {"hwnd": 11, "pid": 1, "exe": "notepad.exe", "minimized": True}
        with patch.object(nb_screen, "_find_window", return_value=selected), patch.object(nb_screen, "focus") as focus, \
                patch.object(nb_screen, "_foreground_window", return_value=selected):
            with self.assertRaisesRegex(RuntimeError, "minimized"):
                nb_screen._keyboard_operation("key", {"combo": "a", "hwnd": 11})
        focus.assert_not_called()
        nb_screen.user32.SendInput.assert_not_called()


class EnvironmentTests(unittest.TestCase):
    def test_high_environment_is_an_allowlist(self):
        hostile = {prefix + "TEST": "evil" for prefix in (
            "COR_", "COMPlus_", "DOTNET_", "APPDOMAIN_MANAGER_", "PYTHON")}
        with patch.dict(os.environ, hostile):
            environment = nb_screen.minimal_environment()
        self.assertFalse(any(name.upper().startswith(tuple(key.upper()[:-4] for key in hostile)) for name in environment))
        self.assertEqual(set(environment), {"SystemRoot", "windir", "SystemDrive", "ComSpec", "TEMP", "TMP",
                                           "PSMODULEPATH", "PATH", "NUMBER_OF_PROCESSORS", "PROCESSOR_ARCHITECTURE"})
        self.assertEqual(environment["TEMP"], os.path.join(nb_screen.BASE, "temp"))
        self.assertNotIn("USERPROFILE", environment)

    def test_scheduler_children_use_same_allowlist(self):
        with tempfile.TemporaryDirectory() as directory, patch.object(nb_screen, "RESTART_LOCK", str(Path(directory, "restart"))), \
                patch.object(nb_screen, "HEARTBEAT", str(Path(directory, "absent"))), \
                patch.object(nb_screen, "_alive", side_effect=[False, False, True]), patch.object(nb_screen.subprocess, "run") as run:
            self.assertTrue(nb_screen._ensure_worker(time.time() + 5))
        self.assertEqual(run.call_args.kwargs["env"], nb_screen.minimal_environment())


class InputSafetyTests(unittest.TestCase):
    def setUp(self):
        for name, value in [("session_lock_state", {"locked": False, "lock_source": "WTS"}),
                            ("_foreground_process_name", ""), ("input_desktop", "Default")]:
            mocked = patch.object(nb_screen, name, return_value=value)
            mocked.start()
            self.addCleanup(mocked.stop)
        self.context = patch.object(nb_screen, "INPUT_CONTEXT", threading.local())
        self.context.start()
        self.addCleanup(self.context.stop)

    def test_coordinates_are_finite_bounded_and_topology_bound(self):
        screen = (0, 0, 200, 100)
        view = {"ox": 0, "oy": 0, "scale": 2, "w": 100, "h": 50, "screen": screen}
        with patch.object(nb_screen, "_virtual_screen", return_value=screen):
            for coordinates in [(-1, 0), (100, 0), (0, 50), (float("nan"), 1), (1, float("inf"))]:
                with self.subTest(coordinates=coordinates), self.assertRaises(ValueError):
                    nb_screen.map_coordinates(*coordinates, view)
        with patch.object(nb_screen, "_virtual_screen", return_value=(0, 0, 100, 100)):
            with self.assertRaisesRegex(ValueError, "changed"):
                nb_screen.map_coordinates(0, 0, view)
        with self.assertRaises(ValueError):
            nb_screen.map_coordinates(float("inf"), 0, absolute=True)

    def test_a_click_never_lands_in_a_window_that_covers_the_one_in_the_picture(self):
        OURS, ITS_DIALOG, ITS_MENU, LOOSE_MENU, SECOND_WINDOW, DESKTOP, OTHER_PROGRAM = 11, 12, 13, 14, 15, 16, 99
        owners = {ITS_DIALOG: OURS, ITS_MENU: ITS_DIALOG}
        titled, untitled = 0x94CF0000, 0x96000000
        user = Mock()
        user.WindowFromPoint.return_value = 5
        user.GetWindow.side_effect = lambda window, which: owners.get(window)
        user.GetWindowLongW.side_effect = lambda window, which: untitled if window in (LOOSE_MENU, DESKTOP, OTHER_PROGRAM) else titled
        with patch.object(nb_screen, "user32", user), patch.object(nb_screen, "_title", return_value="Bank"), \
                patch.object(nb_screen, "_class_name", side_effect=lambda window: "Progman" if window == DESKTOP else "#32768"), \
                patch.object(nb_screen, "_proc_name", side_effect=lambda window: (2 if window == OTHER_PROGRAM else 1, "some.exe")), \
                patch.object(nb_screen, "_move_physical"), patch.object(nb_screen, "_send") as send, \
                patch.object(nb_screen.time, "sleep"):
            for root in (SECOND_WINDOW, DESKTOP, OTHER_PROGRAM, 0):
                user.GetAncestor.return_value = root
                for args in ({"op": "click", "args": {"x": 1, "y": 1}}, {"op": "scroll", "args": {"x": 1, "y": 1}},
                             {"op": "drag", "args": {"x1": 1, "y1": 1, "x2": 2, "y2": 2}}):
                    args["args"].update(abs=True, hwnd=OURS)
                    with self.subTest(root=root, op=args["op"]), self.assertRaisesRegex(RuntimeError, "covers this place"):
                        nb_screen.handle(args)
            send.assert_not_called()
            for root in (OURS, ITS_DIALOG, ITS_MENU, LOOSE_MENU):
                user.GetAncestor.return_value = root
                nb_screen.handle({"op": "click", "args": {"x": 1, "y": 1, "abs": True, "hwnd": OURS}})
            self.assertEqual(send.call_count, 4)

    def test_typing_leaves_the_focus_where_the_last_click_put_it(self):
        window = {"hwnd": 11, "pid": 1, "exe": "form.exe", "title": "Form", "minimized": False}
        other, its_dialog = {**window, "hwnd": 12}, {**window, "hwnd": 13}
        for in_front, brought in ((window, 0), (its_dialog, 0), (other, 1)):
            after = in_front if not brought else window
            with self.subTest(in_front=in_front["hwnd"]), patch.object(nb_screen, "_find_window", return_value=window), \
                    patch.object(nb_screen, "_foreground_window", side_effect=[in_front] + [after] * 5), \
                    patch.object(nb_screen, "user32", Mock(IsIconic=Mock(return_value=False), GetForegroundWindow=Mock(return_value=after["hwnd"]),
                                                            GetWindow=Mock(side_effect=lambda found, which: 11 if found == 13 else None))), \
                    patch.object(nb_screen, "focus") as focus, patch.object(nb_screen, "type_text", return_value=2):
                self.assertEqual(nb_screen._keyboard_operation("type", {"text": "ok", "hwnd": 11})["foreground"], after)
                self.assertEqual(focus.call_count, brought)

    def test_a_window_that_stays_behind_is_not_reported_as_in_front(self):
        user = Mock(GetForegroundWindow=Mock(return_value=99))
        window = {"hwnd": 11, "pid": 1, "exe": "form.exe", "title": "Form", "minimized": False}
        with patch.object(nb_screen, "user32", user), patch.object(nb_screen, "kernel32", Mock()), \
                patch.object(nb_screen, "_find_window", return_value=window), patch.object(nb_screen.time, "sleep"):
            with self.assertRaisesRegex(RuntimeError, "didn't bring"):
                nb_screen.focus(11)

    def test_drag_validates_both_endpoints_before_input(self):
        with patch.object(nb_screen, "_virtual_screen", return_value=(0, 0, 100, 100)), \
                patch.object(nb_screen, "_send") as send, patch.object(nb_screen, "_move_physical") as move:
            with self.assertRaises(ValueError):
                nb_screen.drag(1, 1, 100, 1, absolute=True)
        send.assert_not_called()
        move.assert_not_called()

    def test_drag_releases_on_movement_failure(self):
        with patch.object(nb_screen, "_virtual_screen", return_value=(0, 0, 100, 100)), \
                patch.object(nb_screen, "_send"), patch.object(nb_screen, "_move_physical", side_effect=[None, RuntimeError("fail")]), \
                patch.object(nb_screen, "_release_held_inputs") as release, patch.object(nb_screen.time, "sleep"):
            with self.assertRaisesRegex(RuntimeError, "fail"):
                nb_screen.drag(1, 1, 10, 10, absolute=True)
        release.assert_called_once()

    def test_human_input_stops_batch_and_releases_buttons_and_modifiers(self):
        nb_screen.INPUT_CONTEXT.tick = 10
        user = Mock()
        user.SendInput.side_effect = lambda count, *_: count
        with patch.object(nb_screen, "user32", user), patch.object(nb_screen, "input_desktop", return_value="Default"), \
                patch.object(nb_screen, "_last_input_tick", side_effect=[10, 11, 12, 13]):
            nb_screen._send([nb_screen._mouse(2), nb_screen._key(17)])
            with self.assertRaisesRegex(RuntimeError, "someone started"):
                nb_screen._send([nb_screen._mouse(1)])
        self.assertEqual(user.SendInput.call_count, 2)
        released = user.SendInput.call_args.args[1]
        self.assertEqual(released[0].u.mi.dwFlags, 4)
        self.assertEqual(released[1].u.ki.dwFlags & nb_screen.KEYUP, nb_screen.KEYUP)
        self.assertEqual(nb_screen.INPUT_CONTEXT.held, {})

    def test_type_and_key_recheck_deadline_per_batch(self):
        for function, value in [(nb_screen.type_text, "abc"), (nb_screen.press, "ctrl+a ctrl+b")]:
            with self.subTest(function=function.__name__):
                nb_screen.INPUT_CONTEXT.__dict__.clear()
                nb_screen.INPUT_CONTEXT.request = {"created": time.time(), "timeout": 5}
                user = Mock()
                user.SendInput.side_effect = lambda count, *_: count
                with patch.object(nb_screen, "user32", user), patch.object(nb_screen, "_last_input_tick", return_value=1), \
                        patch.object(nb_screen, "request_expired", side_effect=[False, True]), patch.object(nb_screen.time, "sleep"):
                    with self.assertRaises(TimeoutError):
                        function(value)
                self.assertEqual(user.SendInput.call_count, 1)

    def test_worker_file_lock_is_exclusive(self):
        kernel = Mock()
        kernel.CreateFileW.return_value = 123
        with patch.object(nb_screen, "kernel32", kernel):
            self.assertEqual(nb_screen._worker_lock(), 123)
        self.assertEqual(kernel.CreateFileW.call_args.args[2], 0)

    @unittest.skipUnless(os.name == "nt", "Windows file sharing")
    def test_real_file_lock_exclusion_and_release_without_desktop_input(self):
        with tempfile.TemporaryDirectory() as directory, patch.object(nb_screen, "BASE", directory):
            first = nb_screen._worker_lock()
            try:
                self.assertIsNone(nb_screen._worker_lock())
            finally:
                nb_screen.kernel32.CloseHandle(first)
            second = nb_screen._worker_lock()
            self.assertIsNotNone(second)
            nb_screen.kernel32.CloseHandle(second)


class DeadlineAndAccessTests(unittest.TestCase):
    def test_worker_start_time_consumes_client_budget(self):
        clock = Mock(return_value=100)
        def start(expires):
            self.assertEqual(expires, 101)
            clock.return_value = 102
            return True
        with tempfile.TemporaryDirectory() as directory, patch.object(nb_screen, "QUEUE", directory), \
                patch.object(nb_screen, "OUT", directory), patch.object(nb_screen.time, "time", clock), \
                patch.object(nb_screen, "_ensure_worker", side_effect=start), patch.object(nb_screen, "_write_json") as write, \
                patch.object(nb_screen.sys, "stdin", stdin('{"op":"key","args":{"combo":"a"},"timeout":1}')), \
                redirect_stdout(io.StringIO()):
            self.assertEqual(nb_screen.call(), 3)
        write.assert_not_called()

    def test_folders_that_cannot_be_used_are_named_and_never_created(self):
        for problem, says in ((PermissionError(), "not an administrator"), (FileNotFoundError(), "Set it up again")):
            output = io.StringIO()
            with self.subTest(says=says), patch.object(nb_screen.sys, "stdin", stdin('{"op":"ping"}')), redirect_stdout(output), \
                    patch.object(nb_screen.os, "listdir", side_effect=problem), \
                    patch.object(nb_screen.os, "makedirs") as create, patch.object(nb_screen, "_ensure_worker") as ensure:
                self.assertEqual(nb_screen.call(), 2)
            self.assertIn(says, output.getvalue())
            create.assert_not_called()
            ensure.assert_not_called()


class SessionLockTests(unittest.TestCase):
    def test_wts_decision_and_secondary_signals(self):
        cases = [
            (0, set(), "", True, "WTS"),
            (1, {"lockapp.exe", "logonui.exe"}, "lockapp.exe", False, "WTS"),
            (-1, {"lockapp.exe"}, "", True, "session-process"),
            (-1, {"logonui.exe"}, "", True, "session-process"),
            (-1, set(), "lockapp.exe", True, "foreground"),
            (-1, set(), "logonui.exe", True, "foreground"),
            (-1, set(), "credentialuibroker.exe", False, "secondary-clear"),
            (-1, set(), "", False, "secondary-clear"),
        ]
        for flags, processes, foreground, locked, source in cases:
            with self.subTest(flags=flags, processes=processes, foreground=foreground), \
                    patch.object(nb_screen, "_wts_session_flags", return_value=flags), \
                    patch.object(nb_screen, "_session_process_names", return_value=processes), \
                    patch.object(nb_screen, "_foreground_process_name", return_value=foreground):
                self.assertEqual(nb_screen.session_lock_state(), {"locked": locked, "lock_source": source})

    def test_only_windows_7_and_2008_r2_invert_flags(self):
        for version in [(6, 0), (6, 2), (6, 3), (10, 0)]:
            self.assertTrue(nb_screen._decode_session_flags(0, version))
            self.assertFalse(nb_screen._decode_session_flags(1, version))
        self.assertFalse(nb_screen._decode_session_flags(0, (6, 1)))
        self.assertTrue(nb_screen._decode_session_flags(1, (6, 1)))
        self.assertIsNone(nb_screen._decode_session_flags(-1, (10, 0)))

    @unittest.skipUnless(os.name == "nt", "Windows ABI")
    def test_wts_buffer_layout_level_size_and_cleanup(self):
        self.assertEqual(ctypes.sizeof(nb_screen.WTSINFOEXW), 232)
        self.assertEqual(nb_screen.WTSINFOEXW.Data.offset, 8)
        value = nb_screen.WTSINFOEXW()
        api = Mock()

        def query(server, session, kind, buffer, size):
            self.assertIsNone(server)
            self.assertEqual(session, 0xFFFFFFFF)
            self.assertEqual(kind, 25)
            buffer._obj.value = ctypes.addressof(value)
            size._obj.value = returned_size
            return True

        api.WTSQuerySessionInformationW.side_effect = query
        for level, returned_size, flags, expected in [(1, 232, 0, 0), (1, 232, 1, 1),
                                                       (1, 232, -1, -1), (2, 232, 0, -1),
                                                       (1, 12, 0, -1)]:
            with self.subTest(level=level, size=returned_size, flags=flags):
                value.Level = level
                value.Data.WTSInfoExLevel1.SessionFlags = flags
                api.WTSFreeMemory.reset_mock()
                with patch.object(nb_screen, "wtsapi32", api):
                    self.assertEqual(nb_screen._wts_session_flags(), expected)
                api.WTSFreeMemory.assert_called_once()
        api.WTSQuerySessionInformationW.side_effect = None
        api.WTSQuerySessionInformationW.return_value = False
        with patch.object(nb_screen, "wtsapi32", api):
            self.assertEqual(nb_screen._wts_session_flags(), -1)

    def test_process_fallback_is_scoped_to_worker_session(self):
        entries = (nb_screen.WTS_PROCESS_INFOW * 3)()
        for entry, session, name in zip(entries, [1, 2, 2], ["LockApp.exe", "Explorer.exe", "LogonUI.exe"]):
            entry.SessionId = session
            entry.pProcessName = name
        kernel, api = Mock(), Mock()

        def session_id(pid, output):
            self.assertEqual(pid, os.getpid())
            output._obj.value = 2
            return True

        def enumerate_processes(server, reserved, version, output, count):
            ctypes.cast(output, ctypes.POINTER(ctypes.POINTER(nb_screen.WTS_PROCESS_INFOW)))[0] = entries
            count._obj.value = 3
            return True

        kernel.ProcessIdToSessionId.side_effect = session_id
        api.WTSEnumerateProcessesW.side_effect = enumerate_processes
        with patch.object(nb_screen, "kernel32", kernel), patch.object(nb_screen, "wtsapi32", api):
            self.assertEqual(nb_screen._session_process_names(), {"explorer.exe", "logonui.exe"})
        api.WTSFreeMemory.assert_called_once()


class LockInputTests(unittest.TestCase):
    def setUp(self):
        for name, value in [("INPUT_CONTEXT", threading.local()), ("user32", Mock())]:
            mocked = patch.object(nb_screen, name, value)
            mocked.start()
            self.addCleanup(mocked.stop)

    def test_every_input_op_refuses_before_dispatch(self):
        expected_ops = {"click", "move", "drag", "scroll", "type", "key", "focus"}
        self.assertEqual(nb_screen.INPUT_OPS, expected_ops)
        for foreground, locked, error in [("", True, "session locked: input refused"),
                                           ("credentialuibroker.exe", False, "credential/consent prompt in foreground: input refused"),
                                           ("consent.exe", False, "credential/consent prompt in foreground: input refused")]:
            for op in expected_ops:
                with self.subTest(op=op, foreground=foreground, locked=locked), \
                        tempfile.TemporaryDirectory() as directory, patch.object(nb_screen, "OUT", directory), \
                        patch.object(nb_screen, "session_lock_state", return_value={"locked": locked}), \
                        patch.object(nb_screen, "_foreground_process_name", return_value=foreground), \
                        patch.object(nb_screen, "handle") as handle, patch.object(nb_screen, "_log"):
                    nb_screen._execute_request({"op": op, "args": {}}, "probe.json")
                    response = json.loads(Path(directory, "probe.json").read_text())
                    self.assertEqual(response["error"], error)
                    handle.assert_not_called()
                    nb_screen.user32.SendInput.assert_not_called()

    def test_read_only_ops_bypass_input_guard(self):
        for op in ["ping", "shot", "windows", "uia"]:
            with self.subTest(op=op), tempfile.TemporaryDirectory() as directory, \
                    patch.object(nb_screen, "OUT", directory), patch.object(nb_screen, "_guard_input") as guard, \
                    patch.object(nb_screen, "handle", return_value={}):
                nb_screen._execute_request({"op": op}, "read.json")
                self.assertTrue(json.loads(Path(directory, "read.json").read_text())["ok"])
                guard.assert_not_called()

    def test_send_rechecks_lock_and_never_releases_into_lock_screen(self):
        for locked, foreground, error in [(True, "", "session locked"),
                                          (False, "credentialuibroker.exe", "credential/consent")]:
            nb_screen.INPUT_CONTEXT.held = {(1, 17): nb_screen._key(17, flags=nb_screen.KEYUP)}
            with self.subTest(locked=locked), \
                    patch.object(nb_screen, "session_lock_state", return_value={"locked": locked}), \
                    patch.object(nb_screen, "_foreground_process_name", return_value=foreground):
                with self.assertRaisesRegex(RuntimeError, error):
                    nb_screen._send([nb_screen._key(65)])
                nb_screen._release_held_inputs()
                nb_screen.user32.SendInput.assert_not_called()


class ObservingTests(unittest.TestCase):
    def test_a_person_at_the_pc_goes_first(self):
        kernel = Mock()
        kernel.GetTickCount.return_value = 25_000
        with patch.object(nb_screen, "kernel32", kernel), patch.object(nb_screen, "_guard_session_input"), \
                patch.object(nb_screen, "_last_input_tick", return_value=20_000), \
                patch.object(nb_screen, "_observe_human_input", return_value=20_000):
            with self.assertRaisesRegex(RuntimeError, "someone used this PC"):
                nb_screen._guard_input()
            kernel.GetTickCount.return_value = 40_000
            nb_screen._guard_input()

    def test_heartbeat_tells_whether_the_worker_runs(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory, "heartbeat")
            with patch.object(nb_screen, "HEARTBEAT", str(path)):
                self.assertFalse(nb_screen._alive())
                path.write_text(json.dumps({"timestamp": time.time()}))
                self.assertTrue(nb_screen._alive())
                path.write_text(json.dumps({"timestamp": 1}))
                self.assertFalse(nb_screen._alive())

    def test_elements_come_from_the_protected_script(self):
        process = Mock(returncode=0)
        process.communicate.return_value = ("[]", "")
        with patch.object(nb_screen.subprocess, "Popen", return_value=process) as spawn, \
                patch.object(nb_screen, "_find_window", return_value={"hwnd": 77}):
            self.assertEqual(nb_screen.uia(hwnd=77), [])
        command = spawn.call_args.args[0]
        self.assertEqual(command[0], nb_screen.POWERSHELL)
        self.assertEqual(command[command.index("-File") + 1], nb_screen.UIA_FILE)
        self.assertEqual(command[command.index("-Window") + 1], "77")
        self.assertEqual(spawn.call_args.kwargs["cwd"], nb_screen.CODE_DIR)
        self.assertEqual(spawn.call_args.kwargs["env"], nb_screen.minimal_environment())

    @unittest.skipUnless(HAS_PILLOW, "needs Pillow")
    def test_a_picture_maps_back_to_the_screen_and_says_that_the_pc_is_locked(self):
        from PIL import Image
        with patch.object(nb_screen, "session_lock_state", return_value={"locked": True, "lock_source": "WTS"}), \
                patch.object(nb_screen, "_virtual_screen", return_value=(-100, 0, 200, 80)), \
                patch.object(nb_screen, "LAST_FRAME_HASH", None), patch.object(nb_screen, "VIEWS", {}), \
                patch.object(nb_screen, "_send") as send, patch.object(nb_screen.time, "sleep") as sleep, \
                patch("PIL.ImageGrab.grab", return_value=Image.new("RGB", (200, 80), "blue")) as grab:
            first = nb_screen.shot(width=40)
            sleep.assert_not_called()
            nb_screen.shot(width=40)
            self.assertEqual(grab.call_count, 3, "the same picture twice may be old")
            self.assertEqual(nb_screen._to_phys(20, 8, view_id=first["view_id"]), (0, 40))
        self.assertEqual((first["width"], first["height"], first["scale"], first["locked"]), (40, 16, 5, True))
        with Image.open(io.BytesIO(nb_screen.base64.b64decode(first["jpeg"]))) as picture:
            self.assertEqual((picture.format, picture.size), ("JPEG", (40, 16)))
        send.assert_not_called()


if __name__ == "__main__":
    unittest.main()
