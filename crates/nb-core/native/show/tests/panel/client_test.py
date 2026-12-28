"""The chat's program against a stand-in for the daemon that speaks what docs/show-and-tell.md describes.

  client_test.py <program built from main.swift here> [measure]
"""
import base64
import concurrent.futures
import hashlib
import http.server
import io
import json
import os
import pathlib
import queue
import subprocess
import sys
import tempfile
import threading
import time
import unittest

PROGRAM = sys.argv[1]
KEY = "a-key-for-this-test"
THREADS = [{"id": "one", "title": "Game Builder", "project": "Games", "status": "idle"},
           {"id": "two", "title": "Website", "project": "Shop", "status": "idle"}]
# Nobody presses this one meanwhile.
SHORTCUT = "ctrl+alt+shift+cmd+f12"
PATIENCE = 30
# Where macOS has the temporary files of programs, whatever TMPDIR says.
TEMPORARY = subprocess.run(["getconf", "DARWIN_USER_TEMP_DIR"], capture_output=True, text=True).stdout.strip()


class Daemon(http.server.ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self):
        super().__init__(("127.0.0.1", 0), Handler)
        self.heard = queue.Queue()  # what the socket said
        self.sent, self.recordings, self.wrong_keys, self.asked = [], [], [], []
        self.fail_sends = self.fail_words = 0
        self.stopped_in_the_middle = 0
        self.holds = None  # takes the message, and says nothing until this is set
        self.lose_answers = 0  # takes the message, and the answer never arrives
        self.redirect = None
        self.client = None
        self.connected = threading.Event()
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def handle_error(self, request, address):
        # A program that has just ended doesn't wait for its answers.
        if not isinstance(sys.exc_info()[1], ConnectionError):
            super().handle_error(request, address)

    def tell(self, **message):
        self.client.frame(1, json.dumps(message).encode())

    def hello(self, thread=THREADS[0], shortcut=SHORTCUT):
        self.tell(type="hello", shortcut=shortcut, thread=thread, threads=THREADS)

    def hear(self, kind):
        while True:
            message = self.heard.get(timeout=PATIENCE)
            if message["type"] == kind:
                return message


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def frame(self, kind, data):
        size = bytes([len(data)]) if len(data) < 126 else b"\x7e" + len(data).to_bytes(2, "big") if len(data) < 65536 else b"\x7f" + len(data).to_bytes(8, "big")
        self.wfile.write(bytes([0x80 | kind]) + size + data)
        self.wfile.flush()

    def has_key(self):
        right = self.headers.get("X-NB-Key") == KEY
        if not right:
            self.server.wrong_keys.append(self.path)
        return right

    def do_GET(self):
        if self.path != "/api/show/ws" or not self.has_key():
            return self.answer(403, {"error": "no"})
        accept = hashlib.sha1((self.headers["Sec-WebSocket-Key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()
        self.send_response(101)
        self.send_header("Upgrade", "websocket")
        self.send_header("Connection", "Upgrade")
        self.send_header("Sec-WebSocket-Accept", base64.b64encode(accept).decode())
        self.end_headers()
        self.close_connection = True
        self.server.client = self
        self.server.connected.set()
        while head := self.rfile.read(2):
            size = head[1] & 127
            if size > 125:
                size = int.from_bytes(self.rfile.read(2 if size == 126 else 8), "big")
            mask = self.rfile.read(4)
            data = bytes(b ^ mask[i % 4] for i, b in enumerate(self.rfile.read(size)))
            if head[0] & 15 == 1:
                self.server.heard.put(json.loads(data))
            elif head[0] & 15 == 8:
                break

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        daemon = self.server
        if not self.has_key():
            return self.answer(403, {"error": "no"})
        daemon.asked.append(self.path)
        if self.path == "/api/voice/transcribe":
            if daemon.fail_words:
                daemon.fail_words -= 1
                return self.answer(500, {"error": "It is busy."})
            daemon.recordings.append(base64.b64decode(body["audio_base64"]))
            return self.answer(200, {"text": f"spoken {len(daemon.recordings)}"})
        if self.path == "/api/show/send":
            if daemon.redirect:
                self.send_response(307)
                self.send_header("Location", daemon.redirect)
                self.send_header("Content-Length", "0")
                return self.end_headers()
            if daemon.fail_sends:
                daemon.fail_sends -= 1
                return self.answer(503, {"error": "NB Code is starting."})
            if daemon.stopped_in_the_middle:
                daemon.stopped_in_the_middle -= 1
                return self.answer(409, {"error": "NB Code stopped while it took this message."})
            daemon.sent.append(body)
            if daemon.holds:
                daemon.holds.wait(PATIENCE)
            if daemon.lose_answers:
                daemon.lose_answers -= 1
                self.close_connection = True
                return self.connection.close()
            return self.answer(200, {"ok": True})
        self.answer(404, {"error": "unknown"})

    def answer(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


class Chat:
    """The program, told what to do through its input. It answers each line with its state."""

    def __init__(self, port, folder, suite):
        self.suite = suite
        self.key = pathlib.Path(folder, "key.json")
        self.key.write_text(json.dumps(KEY))
        self.process = subprocess.Popen(
            [PROGRAM, "app", "--show", "--daemon", f"http://127.0.0.1:{port}", "--key-file", str(self.key)],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env={**os.environ, "NB_SHOW_TEST_SUITE": suite})

    def do(self, command="state"):
        self.process.stdin.write(command + "\n")
        self.process.stdin.flush()
        return json.loads(self.process.stdout.readline())

    def until(self, what, command="state"):
        """For what comes over the socket, which has no order with the input."""
        end = time.monotonic() + PATIENCE
        while not what(state := self.do(command)):
            if time.monotonic() > end:
                raise AssertionError(f"never happened, now: {state}")
            time.sleep(0.02)
        return state

    def end(self):
        self.process.kill()
        self.process.wait()
        self.process.stdin.close()
        self.process.stdout.close()
        subprocess.run(["defaults", "delete", self.suite], capture_output=True)
        # macOS leaves an empty file.
        (pathlib.Path.home() / f"Library/Preferences/{self.suite}.plist").unlink(missing_ok=True)


class ChatTest(unittest.TestCase):
    def setUp(self):
        self.folder = tempfile.TemporaryDirectory()
        self.addCleanup(self.folder.cleanup)
        self.daemon = Daemon()
        self.addCleanup(self.daemon.server_close)
        self.addCleanup(self.daemon.shutdown)
        self.left = pathlib.Path(TEMPORARY, f"nb-show-{self.daemon.server_port}")
        self.addCleanup(self.left.unlink, missing_ok=True)
        self.suite = f"nb-show-test-{os.getpid()}-{self._testMethodName}"

    def start(self):
        self.daemon.connected.clear()
        chat = Chat(self.daemon.server_port, self.folder.name, self.suite)
        self.addCleanup(chat.end)
        self.assertTrue(self.daemon.connected.wait(PATIENCE), "the program never came")
        self.daemon.hello()
        chat.until(lambda s: s["thread"] == "one")
        return chat

    def draw(self, chat, thing="Cabin"):
        self.assertTrue(chat.do("shortcut" if not chat.do()["open"] else "show")["drawing"])
        return chat.do(f"mark {thing}")

    def test_shortcut_draws_and_sends(self):
        chat = self.start()
        state = chat.do("shortcut")
        self.assertTrue(state["open"] and state["drawing"])
        self.daemon.hear("opened")
        state = chat.do("mark Cabin at dusk")
        self.assertEqual((state["marks"], state["drawing"], state["keyboards"]), (["Cabin at dusk"], False, 1))
        chat.do("type this kinda world")
        self.assertEqual(self.daemon.asked, [], "nothing leaves the chat before Send")
        chat.do("send")
        state = chat.until(lambda s: not s["marks"])
        self.assertEqual((state["text"], state["notice"]), ("", ""))
        [sent] = self.daemon.sent
        self.assertRegex(sent.pop("client_id"), r"^[0-9a-f-]{36}$")
        [mark] = sent.pop("marks")
        self.assertEqual(sent, {"thread_id": "one", "text": "this kinda world"})
        for picture in ("picture", "detail"):
            self.assertEqual(base64.b64decode(mark.pop(picture), validate=True)[:2], b"\xff\xd8")
        self.assertEqual(mark, {"app": "Firefox", "window": "3d games", "thing": "Cabin at dusk"})
        self.assertEqual(self.daemon.wrong_keys, [])

    def test_shortcut_again_cancels_then_closes(self):
        chat = self.start()
        chat.do("shortcut")
        state = chat.do("shortcut")
        self.assertTrue(state["open"] and not state["drawing"])
        chat.do("type half a sentence")
        self.assertFalse(chat.do("shortcut")["open"])
        self.daemon.hear("closed")
        state = chat.do("shortcut")
        self.assertTrue(state["open"])
        self.assertEqual(state["text"], "half a sentence")

    def test_buttons_and_keys(self):
        chat = self.start()

        def press(label, then):
            # A made-up click can overtake a made-up key, so it is repeated. Once it worked, the button is gone or off.
            chat.until(then, f"press {label}")

        chat.do("shortcut")
        chat.do("mark Cabin")
        press("Draw around something", lambda s: s["drawing"])
        press("Cancel", lambda s: not s["drawing"])
        press("Remove Cabin", lambda s: not s["marks"])
        for key in ("h", "shift return", "i"):
            chat.do(f"key {key}")
        self.assertEqual(chat.do()["text"], "h\ni")
        chat.do("key return")
        chat.until(lambda s: not s["text"])
        chat.do("key x")
        press("Send", lambda s: not s["text"])
        self.assertEqual([sent["text"] for sent in self.daemon.sent], ["h\ni", "x"])
        self.assertFalse(chat.do("press Stop the agent")["pressed"], "nothing to stop")
        self.daemon.tell(type="state", thread_id="one", status="working", step=None)
        chat.until(lambda s: s["pressed"], "press Stop the agent")
        self.daemon.hear("stop")
        self.assertFalse(chat.do("key escape")["open"])
        chat.do("shortcut")
        chat.do("show")
        press("Close", lambda s: not s["open"])

    def test_choose_and_stop(self):
        chat = self.start()
        chat.do("shortcut")
        chat.do("choose " + json.dumps(THREADS[1]))
        self.assertEqual(self.daemon.hear("choose")["thread_id"], "two")
        chat.do("stop")
        self.assertEqual(self.daemon.hear("stop")["thread_id"], "two")
        chat.do("type hi")
        chat.do("send")
        chat.until(lambda s: not s["text"])
        self.assertEqual(self.daemon.sent[0]["thread_id"], "two")
        self.daemon.hello(thread=None)
        chat.until(lambda s: s["thread"] == "")
        chat.do("type hi")
        self.assertIn("Choose a thread", chat.do("send")["notice"])
        self.assertEqual(len(self.daemon.sent), 1)

    def test_repeat_has_the_same_id(self):
        chat = self.start()
        self.daemon.fail_sends = 1
        self.draw(chat)
        chat.do("type look")
        chat.do("send")
        state = chat.until(lambda s: s["notice"])
        self.assertEqual((state["text"], state["marks"], state["button"]), ("look", ["Cabin"], "Try again"))
        self.assertEqual(state["notice"], "Not sent. NB Code is starting.")
        # This time it arrives, and its answer doesn't.
        self.daemon.lose_answers = 1
        chat.do("again")
        chat.until(lambda s: s["notice"] and self.daemon.sent)
        chat.do("again")
        chat.until(lambda s: not s["text"])
        self.assertEqual(self.daemon.sent[0], self.daemon.sent[-1])
        # Something else is a new message.
        chat.do("type look")
        chat.do("send")
        chat.until(lambda s: not s["text"])
        self.assertNotEqual(self.daemon.sent[-1]["client_id"], self.daemon.sent[0]["client_id"])

    def test_removed_picture_goes_nowhere(self):
        chat = self.start()
        self.draw(chat, "Secret")
        self.assertEqual(chat.do("drop")["marks"], [])
        chat.do("type look")
        chat.do("send")
        chat.until(lambda s: not s["text"])
        self.assertEqual(([sent["marks"] for sent in self.daemon.sent], self.daemon.asked), ([[]], ["/api/show/send"]))

    def test_message_that_nobody_knows_about(self):
        chat = self.start()
        self.daemon.stopped_in_the_middle = 1
        chat.do("shortcut")
        chat.do("type look")
        chat.do("send")
        state = chat.until(lambda s: s["notice"])
        self.assertEqual((state["notice"], state["button"], state["text"]), ("NB Code stopped while it took this message.", "", "look"))
        chat.do("send")
        chat.until(lambda s: not s["text"])
        self.assertEqual(len(self.daemon.sent), 1, "the person looked, and sent it as a new one")

    def test_eight_pictures(self):
        chat = self.start()
        for number in range(8):
            self.draw(chat, f"Thing {number}")
        self.assertFalse(chat.do("show")["drawing"])
        chat.do("drop")
        self.assertTrue(chat.do("show")["drawing"])

    def test_drawing_that_fails(self):
        chat = self.start()
        chat.do("shortcut")
        state = chat.do("fail The picture couldn't be taken.")
        self.assertEqual((state["notice"], state["drawing"]), ("The picture couldn't be taken.", False))

    def test_without_screen_recording(self):
        chat = self.start()
        chat.do("blind")
        state = chat.do("shortcut")
        self.assertTrue(state["open"] and not state["drawing"])
        self.assertEqual(state["button"], "Open Settings")
        self.assertEqual(self.daemon.hear("trouble")["what"], "screen_recording")

    def test_open_and_cursor_from_the_daemon(self):
        chat = self.start()
        self.daemon.tell(type="something new")
        self.daemon.tell(type="open", draw=True)
        chat.until(lambda s: s["open"] and s["drawing"])
        self.daemon.tell(type="cursor", thread_id="one", name="Game Builder", x=1, y=2, does="click")
        self.daemon.tell(type="cursor_gone", thread_id="one")
        chat.until(lambda s: s["cursors"] == ["Game Builder click", "gone"])

    def test_shortcut_that_cannot_be(self):
        chat = self.start()
        self.daemon.hello(shortcut="s")
        self.assertEqual(self.daemon.hear("trouble")["what"], "shortcut")
        self.assertIsNone(chat.process.poll())

    def restart(self, chat):
        """The daemon goes away, and the next one starts the program again."""
        self.daemon.client.connection.shutdown(2)
        self.assertEqual(chat.process.wait(PATIENCE), 0)
        self.assertEqual(self.left.stat().st_mode & 0o777, 0o600)
        chat = self.start()
        self.assertFalse(self.left.exists())
        return chat

    def test_restart_keeps_everything(self):
        chat = self.start()
        self.draw(chat, "Cabin")
        chat.do("show")
        chat.do("mark Lamp")
        chat.do("type not sent yet")
        chat = self.restart(chat)
        state = chat.until(lambda s: s["open"])
        self.assertEqual((state["text"], state["marks"]), ("not sent yet", ["Cabin", "Lamp"]))
        chat.do("close")
        chat = self.restart(chat)
        state = chat.until(lambda s: s["marks"])
        self.assertEqual((state["open"], state["text"], state["marks"]), (False, "not sent yet", ["Cabin", "Lamp"]))
        chat.do("shortcut")
        chat.do("send")
        chat.until(lambda s: not s["marks"])
        [sent] = self.daemon.sent
        self.assertEqual([mark["thing"] for mark in sent["marks"]], ["Cabin", "Lamp"])
        self.assertTrue(all(base64.b64decode(mark["detail"]) for mark in sent["marks"]))

    def test_restart_with_nothing_to_keep(self):
        chat = self.start()
        self.daemon.client.connection.shutdown(2)
        chat.process.wait(PATIENCE)
        self.assertFalse(self.left.exists())

    def test_the_chat_stays_where_it_is(self):
        chat = self.start()
        chat.do("corner 123 456")
        self.assertEqual(chat.do("larger")["corner"], [123, 456])
        chat = self.restart(chat)
        self.assertEqual(chat.until(lambda s: s["open"])["corner"], [123, 456])

    def test_turned_off_keeps_nothing(self):
        chat = self.start()
        self.draw(chat)
        chat.do("type not sent yet")
        self.daemon.tell(type="off")
        self.assertEqual(chat.process.wait(PATIENCE), 0)
        self.assertFalse(self.left.exists())

    def test_restart_while_sending(self):
        chat = self.start()
        self.draw(chat)
        chat.do("type look ")
        self.daemon.holds = threading.Event()
        chat.do("send")
        chat.until(lambda _: self.daemon.sent)
        hold, self.daemon.holds = self.daemon.holds, None
        chat = self.restart(chat)
        hold.set()
        state = chat.until(lambda s: not s["marks"])
        self.assertEqual((state["text"], state["notice"]), ("", ""))
        self.assertEqual(len(self.daemon.sent), 2)
        self.assertEqual(self.daemon.sent[0], self.daemon.sent[1], "the daemon takes it once under this id")

    def test_restart_while_listening(self):
        chat = self.start()
        chat.do("shortcut")
        chat.do("dictate")
        chat.until(lambda s: s["voice"] == "listening")
        chat.do("speak 1")
        chat = self.restart(chat)
        self.assertEqual(chat.until(lambda s: s["text"])["text"], "spoken 1")
        self.assertAlmostEqual(len(self.daemon.recordings[0]), 32_044, delta=800)

    def listen(self, chat, seconds=1):
        chat.do("dictate")
        chat.until(lambda s: s["voice"] == "listening")
        chat.do(f"speak {seconds}")

    def test_speaking_and_showing(self):
        chat = self.start()
        chat.do("shortcut")
        chat.do("shortcut")
        self.listen(chat)
        state = chat.do("shortcut")
        self.assertEqual((state["open"], state["drawing"], state["voice"]), (True, True, "listening"))
        chat.do("mark Cabin")
        chat.do("dictate")
        state = chat.until(lambda s: s["text"])
        self.assertEqual((state["text"], state["marks"]), ("spoken 1", ["Cabin"]))

    def test_closing_finishes_the_dictation(self):
        chat = self.start()
        chat.do("shortcut")
        chat.do("shortcut")
        self.listen(chat)
        keyboards = chat.do()["keyboards"]
        self.assertFalse(chat.do("close")["open"])
        state = chat.until(lambda s: s["text"])
        self.assertEqual((state["text"], state["open"], state["keyboards"]), ("spoken 1", False, keyboards))

    def test_dictation_that_fails_is_kept(self):
        chat = self.start()
        chat.do("shortcut")
        chat.do("shortcut")
        self.daemon.fail_words = 2
        self.listen(chat)
        chat.do("dictate")
        state = chat.until(lambda s: s["notice"])
        self.assertEqual((state["notice"], state["button"]), ("That couldn't be written down. It is busy.", "Try again"))
        chat.do("again")
        chat.until(lambda s: s["notice"] and s["voice"] == "off")
        # Whoever speaks again loses nothing either.
        self.listen(chat)
        chat.do("dictate")
        self.assertEqual(chat.until(lambda s: "2" in s["text"])["text"], "spoken 1 spoken 2")
        self.assertEqual(chat.do("again")["voice"], "off", "nothing is left")

    def test_headphones_change_while_listening(self):
        chat = self.start()
        chat.do("shortcut")
        chat.do("shortcut")
        self.listen(chat, 0.5)
        chat.do("headphones on")
        chat.until(lambda s: s["microphones"] == 2)
        self.assertEqual(chat.do("speak 0.5")["voice"], "listening")
        chat.do("headphones off")
        self.assertEqual(chat.until(lambda s: s["text"])["text"], "spoken 1", "it ends only when there is no microphone")
        self.assertAlmostEqual(len(self.daemon.recordings[0]), 32_044, delta=800)

    def test_too_short(self):
        chat = self.start()
        chat.do("shortcut")
        self.listen(chat, 0.1)
        self.assertEqual(chat.do("dictate")["notice"], "That was too short to write down.")

    def test_microphone_that_is_turned_on(self):
        chat = self.start()
        chat.do("deaf on")
        chat.do("shortcut")
        chat.do("dictate")
        self.assertEqual(chat.until(lambda s: s["notice"])["button"], "Open Settings")
        self.assertEqual(self.daemon.hear("trouble")["what"], "microphone")
        self.assertTrue(chat.do("settings")["notice"])
        chat.do("deaf off")
        self.assertFalse(chat.do("settings")["notice"])
        self.assertEqual(self.daemon.hear("trouble_over")["what"], "microphone")

    def test_agents_do_not_write_in_the_chat(self):
        chat = self.start()
        chat.do("shortcut")
        chat.do("shortcut")
        state = chat.do("agent")
        self.assertEqual((state["text"], state["open"]), ("", True))
        self.assertEqual(chat.do("program")["text"], "x", "others do")

    def ask(self, keys=False, points=()):
        self.daemon.tell(type="make_way", id="1", keys=keys, points=list(points))
        start = time.monotonic()
        answer = self.daemon.hear("way")
        return answer["free"], answer.get("why", ""), time.monotonic() - start

    def test_agents_wait_for_the_person(self):
        chat = self.start()
        self.assertEqual(self.ask(keys=True)[:2], (True, ""), "it is closed")
        chat.do("shortcut")
        free, why, after = self.ask(points=[[1, 1]])
        self.assertEqual((free, why), (False, "The person is drawing on the screen. Try again in a moment."))
        self.assertGreater(after, 4.5)
        chat.do("shortcut")
        chat.do("hold on")
        self.daemon.tell(type="make_way", id="2", keys=False, points=[[1, 1]])
        time.sleep(0.5)
        chat.do("hold off")
        self.assertTrue(self.daemon.hear("way")["free"], "as soon as the button is up")

    def test_agents_type_when_the_person_does_not(self):
        chat = self.start()
        chat.do("shortcut")
        chat.do("shortcut")
        chat.do("writing")
        self.assertTrue(self.ask(points=[[1, 1]])[0])
        self.assertTrue(chat.do()["written_in"], "a click elsewhere needs no keyboard")
        # Somebody who writes all the time.
        chat.do("program")
        self.daemon.tell(type="make_way", id="1", keys=True, points=[])
        end = time.monotonic() + 7
        while self.daemon.heard.empty() and time.monotonic() < end:
            chat.do("program")
            time.sleep(0.1)
        answer = self.daemon.hear("way")
        self.assertEqual((answer["free"], answer["why"]), (False, "The person is writing in NB Code's chat. Try again in a moment."))
        # And now they stop.
        free, _, after = self.ask(keys=True)
        state = chat.do()
        self.assertEqual((free, state["open"], state["written_in"]), (True, True, False))
        self.assertGreater(after, 1)

    def test_agents_click_through_the_chat(self):
        chat = self.start()
        chat.do("shortcut")
        place = chat.do("shortcut")["place"]
        self.assertTrue(self.ask(points=[[-9000, -9000]])[0])
        self.assertTrue(chat.do()["takes_mouse"], "it isn't in the way")
        self.assertTrue(self.ask(points=[place])[0])
        self.assertFalse(chat.do()["takes_mouse"])
        chat.until(lambda s: s["takes_mouse"])

    def test_no_daemon(self):
        port = self.daemon.server_port
        self.daemon.shutdown()
        self.daemon.server_close()
        chat = Chat(port, self.folder.name, self.suite)
        self.addCleanup(chat.end)
        self.assertEqual(chat.process.wait(PATIENCE), 1)

    def test_key_goes_nowhere_else(self):
        elsewhere = Daemon()
        self.addCleanup(elsewhere.server_close)
        self.addCleanup(elsewhere.shutdown)
        chat = self.start()
        self.daemon.redirect = f"http://127.0.0.1:{elsewhere.server_port}/api/show/send"
        chat.do("shortcut")
        chat.do("type hi")
        chat.do("send")
        self.assertEqual(chat.until(lambda s: s["notice"])["text"], "hi")
        self.assertEqual((elsewhere.sent, elsewhere.wrong_keys), ([], []))


def measure():
    """Idle for a minute, closed and with an open chat that works, side by side."""
    folder = tempfile.TemporaryDirectory()
    daemons, chats = [], []
    for name in ("closed", "open"):
        daemon = Daemon()
        chat = Chat(daemon.server_port, folder.name, f"nb-show-measure-{os.getpid()}-{name}")
        assert daemon.connected.wait(PATIENCE)
        daemon.hello()
        chat.until(lambda s: s["thread"] == "one")
        daemons.append(daemon)
        chats.append(chat)
    closed, opened = chats
    print(f"load {os.getloadavg()[0]:.0f}")
    times = []
    for _ in range(11):
        times.append(opened.do("shortcut")["opened_ms"])
        opened.do("shortcut")
        opened.do("shortcut")
    print(f"shortcut to window: first {times[0]:.0f} ms, then {sorted(times[1:])[5]:.1f} ms (median of 10)")
    opened.do("shortcut")
    opened.do("shortcut")
    text = "A line of an answer with **bold** words and `code` in it.\n\n" * 40
    before = opened.do()["cpu"]
    for end in range(0, len(text), 60):
        daemons[1].tell(type="said", thread_id="one", message_id="m", **{"from": "agent"}, text=text[:end + 60], done=False)
        time.sleep(0.02)
    used = opened.do()["cpu"] - before
    print(f"an answer growing to {len(text)} characters in 40 steps: {used / 40 * 1000:.1f} ms of processor time a step")
    daemons[1].tell(type="state", thread_id="one", status="working", step="Reads main.rs")
    time.sleep(1)
    start = time.monotonic()
    before = [chat.do() for chat in chats]
    time.sleep(62)
    after = [chat.do() for chat in chats]
    long = time.monotonic() - start
    for name, a, b in zip(("closed", "open, agent works"), before, after):
        print(f"{name}: {(b['cpu'] - a['cpu']) / long * 100:.3f} % of a core, {b['wakeups'] - a['wakeups']} wake-ups in {long:.0f} s, {b['mb']:.1f} MB")
    for chat in chats:
        chat.end()


def run(tests):
    """A few at a time: each one mostly waits for its program to start."""
    def one(test):
        words = io.StringIO()
        result = unittest.TextTestRunner(stream=words, verbosity=0).run(test)
        name = test.id().split(".")[-1]
        print(f"{'passed' if result.wasSuccessful() else 'FAILED'}  {name}" + ("" if result.wasSuccessful() else f"\n{words.getvalue()}"), flush=True)
        return result.wasSuccessful()

    with concurrent.futures.ThreadPoolExecutor(4) as pool:
        return all(list(pool.map(one, tests)))


if __name__ == "__main__":
    if sys.argv[2:] == ["measure"]:
        measure()
    else:
        sys.exit(not run(unittest.defaultTestLoader.loadTestsFromTestCase(ChatTest)))
