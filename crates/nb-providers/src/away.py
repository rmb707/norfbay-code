"""What NB Code runs on a computer that works for it: keeps a copy of a chat's folder and starts the agent in it.

NB Code sends this file there and calls `python3 away.py <job>`. Only Git and Python have to be there. What a job is about
is one line of JSON, in base64 behind its name or as the first line it reads. Parts of files and a Git pack can follow.
Its own computer runs `snapshot` too, so both look at files by the same rules.
"""

import base64
import contextlib
import ctypes
import fcntl
import glob
import hashlib
import json
import os
import select
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import traceback
import unicodedata
from urllib.parse import urlsplit

# For tests, where both computers are the same one.
ROOT = os.environ.get("NB_AWAY_ROOT", "")
HOME = os.path.expanduser("~/.nb-code")
# NB Code makes the same commit from the same files, so an unchanged folder is known by its number.
SNAPSHOT = {f"GIT_{who}_{what}": value for who in ("AUTHOR", "COMMITTER")
            for what, value in (("NAME", "NB Code"), ("EMAIL", "nb-code@localhost"), ("DATE", "946684800 +0000"))}
GIT = ["git", "-c", "core.hooksPath=/dev/null", "-c", "core.fsmonitor=false", "-c", "advice.addEmbeddedRepo=false"]
TAIL = 4096


class Problem(Exception):
    pass


def git(args, folder, index=None, data=None, ok=(0,), out=subprocess.PIPE, where=None):
    env = {**os.environ, "GIT_TERMINAL_PROMPT": "0", "LC_ALL": "C", **(where or {})}
    if args[0] == "commit-tree":
        env.update(SNAPSHOT)
    if index:
        env["GIT_INDEX_FILE"] = index
    given = {"input": data} if data is not None else {"stdin": subprocess.DEVNULL}
    done = subprocess.run([*GIT, *args], cwd=folder, env=env, stdout=out, stderr=subprocess.PIPE, **given)
    if done.returncode not in ok:
        raise Problem(f"git {args[0]}: {done.stderr.decode(errors='replace').strip()}")
    return done.stdout


def line(args, folder, **more):
    return git(args, folder, **more).decode().strip()


def rows(args, folder, **more):
    return [row for row in git([*args, "-z"], folder, **more).split(b"\0") if row]


def read(path):
    try:
        with open(path) as file:
            return json.load(file)
    except (FileNotFoundError, ValueError):
        return None


def write(path, text):
    """All of it or nothing, also when the computer goes off."""
    with open(path + ".new", "w") as file:
        file.write(text)
        file.flush()
        os.fsync(file.fileno())
    os.replace(path + ".new", path)


def read_text(path):
    try:
        with open(path) as file:
            return file.read()
    except FileNotFoundError:
        return ""


def remove(path):
    with contextlib.suppress(FileNotFoundError):
        os.remove(path)


@contextlib.contextmanager
def alone(name):
    """Nothing that waits for the connection happens in here, so whoever comes next gets their turn."""
    os.makedirs(os.path.join(HOME, "locks"), exist_ok=True)
    with open(os.path.join(HOME, "locks", name), "w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        yield


def make_folder(path):
    try:
        os.makedirs(path, exist_ok=True)
    except PermissionError:
        if ROOT:
            # The person's own computer, where it isn't for NB Code to become somebody else.
            raise
        # Folders have the same path as at home, which can start with one that only root can make.
        there = path
        while not os.path.isdir(os.path.dirname(there)):
            there = os.path.dirname(there)
        subprocess.run(["sudo", "-n", "mkdir", there], check=True)
        subprocess.run(["sudo", "-n", "chown", f"{os.getuid()}:{os.getgid()}", there], check=True)
        os.makedirs(path, exist_ok=True)


def is_text(name):
    """Whether every computer can have a file of this name."""
    try:
        return bool(name.decode())
    except UnicodeDecodeError:
        return False


def is_file(path):
    return os.path.islink(path) or (os.path.isfile(path) and os.access(path, os.R_OK))


def is_repository(path):
    return os.path.lexists(os.path.join(path, b".git"))


def is_other_copy(path):
    """Whether it is one more folder of the project it is in, made with `git worktree`."""
    with contextlib.suppress(OSError), open(os.path.join(path, b".git"), "rb") as link:
        return os.path.basename(os.path.dirname(link.read(TAIL).strip())) == b"worktrees"
    return False


def files_in(root, place):
    """The files of a repository inside the project. Its history stays where it is."""
    found = []
    for name in set(rows(["ls-files", "-c", "-o", "--exclude-standard"], os.path.join(root, place), ok=(0, 128))):
        name = os.path.join(place, name.rstrip(b"/"))
        path = os.path.join(root, name)
        if os.path.isdir(path) and not os.path.islink(path):
            if is_repository(path) and not is_other_copy(path):
                found += files_in(root, name)
        elif is_text(name) and is_file(path):
            found.append(name)
    return found


def entries(folder, index, where):
    """The names in an index, each with whether another repository is there."""
    return {row.split(b"\t", 1)[1]: row.startswith(b"160000") for row in rows(["ls-files", "-s"], folder, index=index, where=where)}


def covering(names):
    """Tells whether a name is one of `names` or in a folder that is, which ends with a slash there."""
    files, folders = set(names), tuple(name for name in names if name.endswith(b"/"))
    return lambda name: name in files or name.startswith(folders)


def ignored(folder, names):
    """Those that Git is told to ignore. It doesn't look into other repositories, so for theirs it is asked by name."""
    if not names:
        return set()
    asked = git(["check-ignore", "--no-index", "-z", "--stdin"], folder, data=b"\0".join(names) + b"\0", ok=(0, 1))
    return set(asked.split(b"\0")) - {b""}


def twins(names):
    """Names that are the same as another one here except for how their accents are written. A Mac takes both for one file."""
    odd = [name.decode() for name in names if not name.isascii() and is_text(name)]
    others = {unicodedata.normalize("NFC", name) for name in odd if not unicodedata.is_normalized("NFC", name)}
    return [name.encode() for name in odd if name in others]


def snapshot(folder, index, where=None, apart=None):
    """Puts the files as they are now into `index` and returns them as a tree.

    An index from an earlier time knows the files both sides have. They stay in it when Git is told to ignore them, because
    otherwise they would count as deleted, and the other side would lose them. At home, where `apart` is given, those are
    the person's own from then on. The files in `apart` are too. `own` gets the names of what is left out for that.
    """
    root, is_home, own = os.fsencode(folder), apart is not None, set()
    first = os.path.join(folder, line(["rev-parse", "--git-path", "index"], folder, where=where))
    has_real = os.path.isfile(first) and os.path.getsize(first) > 0
    if has_real and not os.path.exists(index):
        # With its time: Git only compares the content of files that are as new as the index.
        shutil.copy2(first, index)
    # Exit code 1: some files could not be read, or a repository in there has no commit yet.
    git(["add", "--all", "--ignore-errors", "--", "."], folder, index, ok=(0, 1), where=where)
    now = entries(folder, index, where)
    left = rows(["ls-files", "-o", "--exclude-standard"], folder, index=index, where=where)
    inside = [name for name, is_other in now.items() if is_other] + [name[:-1] for name in left if name.endswith(b"/")]
    is_apart = covering([os.fsencode(name) for name in apart or ()])
    out, more = [name for name in now if not is_text(name) or is_apart(name)], []
    for name in inside:
        path = os.path.join(root, name)
        if is_other_copy(path):
            out.append(name)
        elif is_repository(path):
            out.append(name)
            more += files_in(root, name)
    real = entries(folder, None, where) if has_real else {}
    if is_home:
        own = {*ignored(folder, more), *rows(["ls-files", "-c", "-i", "--exclude-standard"], folder, index=index)} - real.keys()
        more = [name for name in more if name not in own and not is_apart(name)]
        out += [*own, *twins(now)]
    if has_real:
        # Added with force although Git ignores them. The same name in other letters is the same file on some computers.
        forced = [name for name, is_other in real.items()
                  if not (is_other or name in now or is_apart(name))
                  and is_text(name) and is_file(os.path.join(root, name))]
        known = {name.decode(errors="replace").casefold() for name in now} if forced else ()
        more += [name for name in forced if name.decode().casefold() not in known]
    for how, names in (("--force-remove", out), ("--add", more)):
        if names:
            git(["update-index", how, "-z", "--stdin"], folder, index, b"\0".join(names) + b"\0", where=where)
    tree = line(["write-tree"], folder, index=index, where=where)
    return tree, [name.decode() for name in own if is_text(name)]


def snapshot_at_home(job):
    """`kept` is the index of the last time, and `index` the one to fill."""
    for kept in (job["kept"], None):
        if kept and os.path.exists(kept):
            shutil.copy2(kept, job["index"])
        try:
            tree, own = snapshot(job["folder"], job["index"], apart=job["apart"])
            return {"tree": tree, "own": own}
        except Problem:
            if not kept:
                raise
            # It may be broken. One can be made from nothing, it just takes longer.
            remove(job["index"])
            remove(job["index"] + ".lock")


class Chat:
    """The folder of one chat here, and what NB Code keeps about it.

    An agent may do what it wants with `.git` in there, so this finds its way without it.
    """

    def __init__(self, job):
        self.id, self.folder = job["chat"], ROOT + job["folder"]
        self.store = os.path.join(HOME, "projects", job["project"] + ".git")
        self.gitdir = os.path.join(self.store, "worktrees", self.id)
        self.where = {"GIT_DIR": self.gitdir, "GIT_WORK_TREE": self.folder}
        self.own = os.path.join(HOME, "folders", self.id)
        self.index = os.path.join(self.own, "index")
        self.doing, self.given = os.path.join(self.own, "doing.json"), os.path.join(self.own, "given.json")
        os.makedirs(self.own, exist_ok=True)

    def make_gitdir(self, about):
        if os.path.isfile(os.path.join(self.gitdir, "HEAD")):
            return
        # Git makes it beside the folder, because it wants an empty one.
        aside = os.path.join(self.own, self.id)
        for old in (self.gitdir, aside):
            shutil.rmtree(old, ignore_errors=True)
        git(["worktree", "add", "-f", "--no-checkout", "--detach", aside, about["head"]], self.store)
        link = os.path.join(self.folder, ".git")
        write(os.path.join(self.gitdir, "gitdir"), link + "\n")
        if not os.path.isdir(link):
            write(link, f"gitdir: {self.gitdir}\n")
        shutil.rmtree(aside, ignore_errors=True)
        self.point(about)

    def point(self, about):
        """Makes `head` the last commit on `branch`, or without one."""
        remove(os.path.join(self.gitdir, "index.lock"))
        git(["read-tree", about["head"]], self.folder, where=self.where)
        git(["update-index", "-q", "--refresh"], self.folder, ok=(0, 1), where=self.where)
        if about["branch"]:
            git(["update-ref", "refs/heads/" + about["branch"], about["head"]], self.store)
            git(["symbolic-ref", "HEAD", "refs/heads/" + about["branch"]], self.folder, where=self.where)
        else:
            git(["update-ref", "--no-deref", "HEAD", about["head"]], self.folder, where=self.where)

    def begin(self, about):
        """Makes the folder what `about` says. From here on that happens even when this program is ended."""
        write(self.doing, json.dumps(about))
        self.finish()

    def finish(self):
        """Goes on with what was begun. It can be cut off anywhere, and is done again then."""
        about = read(self.doing)
        if not about:
            return
        make_folder(self.folder)
        if about["fresh"]:
            remove(self.index)
            shutil.rmtree(self.gitdir, ignore_errors=True)
        self.make_gitdir(about)
        remove(self.index + ".lock")
        git(["read-tree", "--reset", "-u", about["commit"]], self.folder, self.index, where=self.where)
        # A branch that another agent is on is its own. What it did there is only in this one.
        others = self.checked_out(lambda place: place != self.id)
        for name, commit in about["refs"].items():
            if name not in others:
                git(["update-ref", name, commit], self.store)
        if about["moves"]:
            self.point(about)
        write(self.given, json.dumps(about))
        remove(self.doing)

    def look(self):
        """What the folder is like now, or `None` when it isn't there."""
        self.finish()
        given = read(self.given)
        if not given or not os.path.isdir(self.folder):
            return None
        self.make_gitdir(given)
        remove(self.index + ".lock")
        try:
            tree, _ = snapshot(self.folder, self.index, self.where)
        except Problem:
            # Such as after `git gc --prune=now`, which deletes what only this index still names.
            remove(self.index)
            remove(self.index + ".lock")
            tree, _ = snapshot(self.folder, self.index, self.where)
        head = line(["rev-parse", "-q", "--verify", "HEAD^{commit}"], self.folder, ok=(0, 1, 128), where=self.where) or given["head"]
        commit = line(["commit-tree", tree, "-p", head, "-m", "NB Code"], self.folder, where=self.where)
        branch = line(["symbolic-ref", "-q", "--short", "HEAD"], self.folder, ok=(0, 1), where=self.where)
        return {"commit": commit, "head": head, "branch": branch, "given": given["commit"]}

    def checked_out(self, which):
        """The branches that folders of the project are on, of those whose name is `which`."""
        used = set()
        for place in filter(which, os.listdir(os.path.join(self.store, "worktrees"))):
            with contextlib.suppress(OSError), open(os.path.join(self.store, "worktrees", place, "HEAD")) as head:
                used.add(head.read().strip().replace("ref: ", "", 1))
        return used

    def refs(self, known):
        """Branches and tags that aren't as NB Code knows them. The branch a chat is on comes with that chat, but agents
        also make folders of their own."""
        used = self.checked_out(set(os.listdir(os.path.join(HOME, "folders"))).__contains__)
        listed = git(["for-each-ref", "--format=%(refname) %(objectname)", "refs/heads", "refs/tags"], self.store)
        found = dict(row.rsplit(" ", 1) for row in listed.decode(errors="replace").splitlines())
        return {name: commit for name, commit in found.items() if known.get(name) != commit and name not in used}

    def stashes(self):
        return git(["log", "-g", "--format=%H", "refs/stash", "--"], self.store, ok=(0, 128)).decode().split()


def commits_of(store, ids):
    """Those that are there."""
    asked = "".join(it + "\n" for it in ids).encode()
    answer = git(["cat-file", "--batch-check=%(objecttype) %(objectname)"], store, data=asked).decode() if ids else ""
    return [row.split()[1] for row in answer.splitlines() if row.startswith("commit ")]


def cut_off(store):
    return read_text(os.path.join(store, "shallow")).split()


def end_history_at(store, commits):
    """Lists commits that have no parents here. That has to happen before they arrive: this program can be ended at any
    moment, and Git goes no further than a commit whose parents it can't find. Whether any of them is new on the list.

    Whoever calls this has the project for themselves, so of NB Code nobody else is here."""
    path = os.path.join(store, "shallow")
    # Git's own lock, which it holds for as long as a fetch takes that changes the same list. Here it is a second name of
    # `mine`, so one that this program left behind is known.
    lock, mine, held, until = path + ".lock", path + ".nb", False, time.time() + 30
    with contextlib.suppress(FileNotFoundError):
        if os.path.samefile(mine, lock):
            remove(lock)
    if set(commits) <= {*cut_off(store)}:
        return False
    open(mine, "a").close()
    while not held:
        try:
            os.link(mine, lock)
            held = True
        except FileExistsError:
            # A fetch that was ended can leave it behind too. Then, or after a long wait, it goes without. Should that fetch
            # still be at work, it puts its own list back, and `mend` finds what is missing the next time.
            with contextlib.suppress(FileNotFoundError):
                if time.time() > min(until, os.path.getmtime(lock) + 600):
                    break
            time.sleep(0.1)
        except OSError:
            # Not every disk knows second names.
            break
    try:
        write(path, "".join(it + "\n" for it in sorted({*cut_off(store), *commits})))
    finally:
        if held:
            remove(lock)
    return True


def is_whole(store, commits, files_of=()):
    """Whether Git finds everything that came before these, and all files of `files_of`."""
    try:
        git(["rev-list", "--quiet", "--stdin"], store, data="".join(it + "\n" for it in commits).encode())
        if files_of:
            git(["rev-list", "--quiet", "--objects", "--no-walk", *files_of], store)
        return True
    except Problem:
        return False


def mend(store, commits):
    """Ends the history at each commit whose parents aren't here, for `commits` and all branches. One such commit stops
    everybody who works with this project here. Whether there was one."""
    places = glob.glob(os.path.join(glob.escape(store), "worktrees", "*", "HEAD"))
    heads = [head for head in (read_text(place).strip() for place in places) if not head.startswith("ref: ")]
    branches = git(["for-each-ref", "--format=%(objectname)"], store).decode().split()
    cut, parents, missing = {*cut_off(store)}, {}, set()
    left = [it for it in (*commits, *heads, *branches) if it]
    with tempfile.TemporaryFile() as trouble:
        with subprocess.Popen([*GIT, "cat-file", "--batch"], cwd=store, env={**os.environ, "LC_ALL": "C"},
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=trouble) as git_says:
            while left:
                one = left.pop()
                if one in parents or one in missing:
                    continue
                git_says.stdin.write(one.encode() + b"\n")
                git_says.stdin.flush()
                about = git_says.stdout.readline().split()
                if len(about) != 3:
                    missing.add(one)
                    continue
                text = git_says.stdout.read(int(about[2]) + 1).split(b"\n\n", 1)[0].decode(errors="replace").splitlines()
                before = [row.split()[1] for row in text if row.startswith("parent ")] if about[1] == b"commit" else []
                parents[one] = [] if one in cut else before
                # What a tag is about.
                left += parents[one] + ([text[0].split()[1]] if about[1] == b"tag" else [])
            git_says.stdin.close()
        # Git also says that something is missing when it can't read it. That can pass, but the list stays.
        trouble.seek(0)
        said = [row for row in trouble.read().decode(errors="replace").splitlines() if row.startswith(("error:", "fatal:"))]
    unread = [one for one in missing if os.path.lexists(os.path.join(store, "objects", one[:2], one[2:]))]
    if said or unread:
        raise Problem(said[0] if said else f"{unread[0]} can't be read")
    ends = [one for one, before in parents.items() if not missing.isdisjoint(before)]
    # About a pack that it can't open, it says nothing at all.
    for pack in glob.glob(os.path.join(glob.escape(store), "objects", "pack", "pack-*")) if ends else []:
        if pack.endswith((".pack", ".idx")):
            with contextlib.suppress(FileNotFoundError), open(pack, "rb"):
                pass
    return end_history_at(store, ends)


def notes_of(session):
    """The files in which Claude Code keeps a conversation, with the length of each and what its end looks like."""
    found = {}
    if not session or not session.get("id"):
        return found
    projects = os.path.join(ROOT + session["home"], "projects")
    for folder in sorted(os.listdir(projects)) if os.path.isdir(projects) else []:
        log = os.path.join(projects, folder, session["id"] + ".jsonl")
        if not os.path.isfile(log):
            continue
        files = [log]
        for place, _, names in os.walk(log[: -len(".jsonl")]):
            files += [os.path.join(place, name) for name in names]
        for path in files[:5000]:
            if os.path.isfile(path) and not os.path.islink(path):
                size = os.path.getsize(path)
                found[os.path.relpath(path, ROOT + session["home"])] = [size, end_of(path, size)]
        break
    return found


def end_of(path, size):
    with open(path, "rb") as file:
        file.seek(max(0, size - TAIL))
        return hashlib.sha256(file.read(min(size, TAIL))).hexdigest()


def parts_for(session, mine):
    """What NB Code lacks. `have` is what is at home, and `both` what was the same on both sides the last time."""
    home, have, both, parts = ROOT + session["home"], session["have"], session["both"], []
    for path, (size, end) in mine.items():
        theirs, last = have.get(path), both.get(path)
        if theirs == [size, end]:
            continue
        # Notes grow, so mostly it is what came after the end of the ones at home.
        if theirs and theirs[0] < size and end_of(os.path.join(home, path), theirs[0]) == theirs[1]:
            start = theirs[0]
        elif [size, end] != last and (theirs is None or theirs == last):
            start = 0
        else:
            # They went on at home, and that is what counts.
            continue
        parts.append({"path": path, "from": start, "bytes": size - start})
    return parts


def put_part(path, start, source, size):
    make_folder(os.path.dirname(path))
    if start:
        with open(path, "r+b") as file:
            file.seek(start)
            copy(source, file, size)
            file.truncate()
        return
    with tempfile.NamedTemporaryFile(dir=os.path.dirname(path), delete=False) as file:
        copy(source, file, size)
    os.replace(file.name, path)


def copy(source, target, size):
    while size:
        piece = source.read(min(size, 1 << 20))
        if not piece:
            raise Problem("the connection ended too early")
        target.write(piece)
        size -= len(piece)


def hello(_):
    """Whether everything an agent needs is there."""
    url = urlsplit(os.environ.get("ANTHROPIC_BASE_URL", ""))
    reached = None
    if url.hostname:
        try:
            socket.create_connection((url.hostname, url.port or 443), 5).close()
            reached = True
        except OSError:
            reached = False
    return {"git": shutil.which("git"), "home": os.path.expanduser("~"), "models": reached, "cores": os.cpu_count(),
            "system": os.uname().sysname}


def take(_):
    """Gives NB Code the files as they are now, with what the agent committed and what it said."""
    job = json.loads(sys.stdin.buffer.readline())
    chat, said, pack = Chat(job), {"there": False, "known": [], "cut": [], "refs": {}, "stashes": []}, None
    # After a reply its agent has to be gone, or what it still does would be missed.
    seat = take_seat(chat.id, None) if job["last"] else None
    if os.path.isdir(chat.store):
        with alone("chat-" + chat.id):
            said["known"], said["cut"] = commits_of(chat.store, job["known"]), cut_off(chat.store)
            now = chat.look()
            if now:
                said.update(now, there=True, refs=chat.refs(job["refs"]), stashes=chat.stashes())
                new = [it for it in (now["commit"], *said["refs"].values(), *said["stashes"]) if it not in said["known"]]
                if new:
                    pack = tempfile.TemporaryFile(dir=HOME)
                    wanted = "\n".join([*new, "--not", *said["known"]]) + "\n"
                    send = lambda: git(["pack-objects", "--revs", "--thin", "--stdout", "-q"], chat.store,
                                       data=wanted.encode(), out=pack)
                    try:
                        send()
                    except Problem:
                        if is_whole(chat.store, [*new, *said["known"]]):
                            raise
                        with alone("project-" + job["project"]):
                            mend(chat.store, [*new, *said["known"]])
                        said["cut"] = cut_off(chat.store)
                        pack.seek(0)
                        pack.truncate()
                        send()
    session = job.get("session")
    said["notes"] = notes_of(session)
    said["parts"] = parts_for(session, said["notes"]) if session else []
    if seat:
        seat.close()
    out = sys.stdout.buffer
    out.write(json.dumps(said).encode() + b"\n")
    for part in said["parts"]:
        with open(os.path.join(ROOT + session["home"], part["path"]), "rb") as file:
            file.seek(part["from"])
            copy(file, out, part["bytes"])
    if pack:
        pack.seek(0)
        shutil.copyfileobj(pack, out)
    out.flush()


def give(_):
    """Makes the folder here the same as the one at home."""
    source = sys.stdin.buffer
    job = json.loads(source.readline())
    chat, store = Chat(job), None
    with tempfile.TemporaryFile(dir=HOME) as letter:
        # Nothing is touched before all of it is here.
        shutil.copyfileobj(source, letter)
        files = sum(part["bytes"] for part in job["parts"])
        if letter.tell() < files or (job["pack"] and letter.tell() == files):
            raise Problem("the connection ended too early")
        with alone("project-" + job["project"]):
            store = chat.store
            if not os.path.isdir(store):
                os.makedirs(os.path.dirname(store), exist_ok=True)
                shutil.rmtree(store + ".new", ignore_errors=True)
                git(["init", "-q", "--bare", store + ".new"], HOME)
                # The machine is gone before old snapshots take up room.
                git(["config", "gc.auto", "0"], store + ".new")
                os.replace(store + ".new", store)
            for name, value in job["settings"].items():
                git(["config", name, value], store)
            os.makedirs(os.path.join(store, "info"), exist_ok=True)
            write(os.path.join(store, "info", "exclude"), job["ignored"])
            end_history_at(store, job["cut"])
            if job["pack"]:
                letter.seek(files)
                unpacked = subprocess.run([*GIT, "index-pack", "--stdin", "--fix-thin"], cwd=store, stdin=letter,
                                          stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
                if unpacked.returncode:
                    raise Problem("git index-pack: " + unpacked.stderr.decode(errors="replace").strip())
            # Before a branch leads to it. NB Code left out what it took to be here. Once the gap is on the list, it knows
            # better and sends that too.
            tips = [it for it in (job["commit"], job["head"]) if it]
            whole = lambda: is_whole(store, [*tips, *job["refs"].values()], tips)
            # An agent's `git gc` or fetch may have shortened the list meanwhile, so that is looked at first.
            if job["pack"] and not whole() and not (end_history_at(store, job["cut"]) and whole()):
                if mend(store, job["known"]):
                    return {"changed": True}
                raise Problem("a part of the history is missing")
        with alone("chat-" + chat.id):
            if job["commit"]:
                now = chat.look()
                if (now and now["commit"]) != job["expected"]:
                    return {"changed": True}
                about = {name: job[name] for name in ("commit", "head", "branch", "refs")}
                moves = not now or (now["head"], now["branch"]) != (job["head"], job["branch"])
                chat.begin({**about, "fresh": not now, "moves": moves})
            letter.seek(0)
            for part in job["parts"]:
                put_part(ROOT + part["path"], part["from"], letter, part["bytes"])
    return {"done": True}


def forget(_):
    """Takes away what a chat had on the person's own computer. NB Code has all of it by then."""
    chat = Chat(json.loads(sys.stdin.buffer.readline()))
    if not ROOT:
        raise Problem("only a rented machine has the folder where it is at home")
    take_seat(chat.id, None).close()
    for path in (chat.folder, chat.own, chat.gitdir):
        shutil.rmtree(path, ignore_errors=True)
    remove(os.path.join(HOME, "seats", chat.id))
    used = os.path.join(chat.store, "worktrees")
    if not (os.path.isdir(used) and os.listdir(used)):
        shutil.rmtree(chat.store, ignore_errors=True)


def tree_of(root):
    listed = subprocess.run(["ps", "-A", "-o", "pid=,ppid="], stdout=subprocess.PIPE).stdout.decode()
    pairs = [tuple(map(int, row.split())) for row in listed.splitlines() if len(row.split()) == 2]
    found = [root]
    for pid in found:
        found += [child for child, parent in pairs if parent == pid and child not in found]
    return found


def left_behind(parents, ours):
    """Of `ours`, what a shell left that was ended from outside, and what that started. `parents` has every program that
    Cygwin knows, with its parent.

    A Cygwin shell that ends by itself hands its programs to number 1, also those that are meant to stay. One that is
    ended the way Windows ends a program, which is how an agent stops a command there, can't do that: its programs go on
    naming it. Windows doesn't count them as its own, so the agent never reaches them.
    """
    found = {pid for pid in ours if parents[pid] > 1 and parents[pid] not in parents}
    while more := {pid for pid in ours if parents[pid] in found} - found:
        found |= more
    return found


def has_hung_up():
    """On Windows, whether nobody reads the output any more. Cygwin's `poll` doesn't tell, but Windows does about the pipe
    itself. Asked without writing: the output is the agent's, or the command's, byte for byte.

    Only a clear answer counts. An agent that is still heard must not be ended because the question failed.

    Only for `Output`: a native program's write that the question meets comes back with nothing written, though some of it
    went, and the program sends that again."""
    try:
        cygwin, windows = ctypes.CDLL("cygwin1.dll"), ctypes.CDLL("ntdll.dll")
        cygwin._get_osfhandle.restype, cygwin._get_osfhandle.argtypes = ctypes.c_void_p, [ctypes.c_int]
        windows.NtQueryInformationFile.argtypes = [ctypes.c_void_p] * 3 + [ctypes.c_uint32, ctypes.c_int]
        done, about = (ctypes.c_void_p * 2)(), (ctypes.c_uint32 * 10)()
        # 24: FilePipeLocalInformation. The ninth number is the state of the pipe, 4 once the other end is closed.
        failed = windows.NtQueryInformationFile(cygwin._get_osfhandle(1), done, about, ctypes.sizeof(about), 24)
        if failed:
            raise Problem(f"Windows would not say whether the output is read: {failed & 0xffffffff:#x}")
        return about[8] == 4
    except Exception:
        note_failure()
        return False


class Output:
    """On Windows, what the agent prints goes through this program. So only this program writes to the connection, and it
    can ask about it while it doesn't."""

    def __init__(self):
        self.writing = threading.Lock()

    def copy(self, source):
        """Until nothing holds `source` any more, or nobody reads. Closing it tells those who still write."""
        with source:
            try:
                while data := os.read(source.fileno(), 65536):
                    self.send(data)
            except BrokenPipeError:
                pass
            except OSError:
                note_failure()

    def send(self, data):
        rest = memoryview(data)
        while rest:
            try:
                with self.writing:
                    rest = rest[os.write(1, rest):]
            except BlockingIOError:
                # Full, on a connection that doesn't make a write wait.
                time.sleep(0.01)

    def is_unheard(self):
        # A write that waits is a reader that is slow. One that is gone makes it fail.
        if not self.writing.acquire(blocking=False):
            return False
        try:
            return has_hung_up()
        finally:
            self.writing.release()


def note_failure():
    """Of the cleanup on Windows. In a file, because what a run prints belongs to the agent, or to the command."""
    with contextlib.suppress(OSError), open(os.path.join(HOME, "cleanup-error.log"), "w") as file:
        traceback.print_exc(file=file)


def number_in(path):
    with open(path) as file:
        return int(file.read())


def in_order(pids):
    """Who reads a pipe goes before who fills it, and `xargs` before all: with half of its input, `xargs kill` would end
    programs by numbers that others can have by now."""
    def is_xargs(pid):
        with contextlib.suppress(OSError), open(f"/proc/{pid}/exename") as file:
            return "/xargs" in file.read()
        return False

    return sorted(pids, key=lambda pid: (not is_xargs(pid), -pid))


class Job:
    """On Windows: everything an agent starts, however it does that. Cygwin doesn't know this by itself, because the agent
    is a Windows program, and the shells it starts count as started by nobody.

    This program joins the job before it starts the agent, and the job takes along whatever is started from inside it.
    """

    def __init__(self):
        self.windows = ctypes.CDLL("kernel32.dll")
        handle, number, yes = ctypes.c_void_p, ctypes.c_uint32, ctypes.c_int
        for name, result, arguments in (
                ("CreateJobObjectW", handle, [handle, handle]), ("GetCurrentProcess", handle, []),
                ("GetCurrentProcessId", number, []), ("AssignProcessToJobObject", yes, [handle, handle]),
                ("QueryInformationJobObject", yes, [handle, yes, handle, number, handle]),
                ("OpenProcess", handle, [number, yes, number]), ("IsProcessInJob", yes, [handle, handle, handle]),
                ("TerminateProcess", yes, [handle, number]), ("CloseHandle", yes, [handle]),
                ("GetProcessTimes", yes, [handle] * 5), ("CreateToolhelp32Snapshot", handle, [number, number]),
                ("Process32First", yes, [handle, handle]), ("Process32Next", yes, [handle, handle])):
            function = getattr(self.windows, name)
            function.restype, function.argtypes = result, arguments
        self.job = self.windows.CreateJobObjectW(None, None)
        if not (self.job and self.windows.AssignProcessToJobObject(self.job, self.windows.GetCurrentProcess())):
            raise Problem("Windows would not keep track of what the agent starts")

    def members(self):
        """Their Windows numbers, without this program."""
        class List(ctypes.Structure):
            _fields_ = [("assigned", ctypes.c_uint32), ("listed", ctypes.c_uint32), ("numbers", ctypes.c_size_t * 4096)]

        found = List()
        # 3: JobObjectBasicProcessIdList. It also says no when there are more than the list holds, and fills it.
        told = self.windows.QueryInformationJobObject(self.job, 3, ctypes.byref(found), ctypes.sizeof(found), None)
        if not (told or found.listed):
            raise Problem("Windows would not say what the agent has running")
        return set(found.numbers[:found.listed]) - {self.windows.GetCurrentProcessId()}

    def look(self):
        """Every program that Cygwin knows with its parent, and those in the job with their Windows numbers and when they
        started."""
        members, parents, ours = self.members(), {}, {}
        for name in filter(str.isdigit, os.listdir("/proc")):
            pid = int(name)
            with contextlib.suppress(OSError, ValueError):
                parents[pid] = number_in(f"/proc/{pid}/ppid")
                windows = number_in(f"/proc/{pid}/winpid")
                if windows in members:
                    ours[pid] = windows, self.born(windows)
        return parents, ours

    def started(self, process):
        times = (ctypes.c_uint64 * 4)()
        self.windows.GetProcessTimes(process, *(ctypes.byref(times, at) for at in (0, 8, 16, 24)))
        return times[0]

    def born(self, windows):
        """When the program with this Windows number started, or 0 when it is gone."""
        # PROCESS_QUERY_LIMITED_INFORMATION
        process = self.windows.OpenProcess(0x1000, False, windows)
        if not process:
            return 0
        started = self.started(process)
        self.windows.CloseHandle(process)
        return started

    def below(self, programs):
        """The Windows programs that `programs` started, each a number and when it started. Cygwin has no number for
        those."""
        class Entry(ctypes.Structure):
            _fields_ = [("size", ctypes.c_uint32), ("usage", ctypes.c_uint32), ("number", ctypes.c_uint32),
                        ("heap", ctypes.c_size_t), ("module", ctypes.c_uint32), ("threads", ctypes.c_uint32),
                        ("parent", ctypes.c_uint32), ("priority", ctypes.c_int32), ("flags", ctypes.c_uint32),
                        ("name", ctypes.c_char * 260)]

        entry, parents = Entry(size=ctypes.sizeof(Entry)), {}
        # TH32CS_SNAPPROCESS
        listed = self.windows.CreateToolhelp32Snapshot(2, 0)
        more = self.windows.Process32First(listed, ctypes.byref(entry))
        while more:
            parents[entry.number] = entry.parent
            more = self.windows.Process32Next(listed, ctypes.byref(entry))
        self.windows.CloseHandle(listed)
        found, members = dict(programs), self.members()
        # Windows gives the number of a parent that is gone to another program, which is younger than the child.
        while more := {it: born for it in members - found.keys()
                       if parents.get(it) in found and 0 < found[parents[it]] <= (born := self.born(it))}:
            found.update(more)
        return [it for it in found.items() if it not in programs]

    def terminate(self, windows, born=None):
        """Ends the program with this number, if it is in the job and, with `born`, is still the one that started then."""
        # While it is open no other program gets the number.
        # PROCESS_TERMINATE and PROCESS_QUERY_LIMITED_INFORMATION
        process = self.windows.OpenProcess(0x1001, False, windows)
        if process:
            inside = ctypes.c_int()
            if (born in (None, self.started(process))
                    and self.windows.IsProcessInJob(process, self.job, ctypes.byref(inside)) and inside.value):
                self.windows.TerminateProcess(process, 1)
            self.windows.CloseHandle(process)

    def sweep(self, seen):
        """Ends what was left behind, if it was so the last time too: a program that is just ending can look like that for
        a moment. Returns what it saw this time."""
        parents, ours = self.look()
        left = {pid: ours[pid] for pid in left_behind(parents, ours)}
        due = [left[pid] for pid in in_order(pid for pid in left if seen.get(pid) == left[pid])]
        if due:
            # Looked up while all of them are there.
            for windows, born in [*due, *self.below(due)]:
                self.terminate(windows, born)
        return left

    def ask(self, agent):
        """Asks what the agent started to leave, and gives it a moment."""
        ours = self.look()[1]
        for pid in in_order(set(ours) - {agent}):
            with contextlib.suppress(OSError, ValueError):
                windows, born = ours[pid]
                if number_in(f"/proc/{pid}/winpid") == windows and self.born(windows) == born:
                    os.kill(pid, signal.SIGTERM)
        until = time.time() + 5
        while time.time() < until and self.members():
            time.sleep(0.05)

    def end(self, agent):
        """As `end` does. The agent gets no signal, because Windows has none that only asks, and its input closes with the
        connection."""
        try:
            self.ask(agent)
        except Exception:
            note_failure()
        # Until there is none, as one can start while the others end. Not for ever, so that this program ends.
        until, failure = time.time() + 10, None
        while time.time() < until:
            try:
                left = self.members()
                if not left:
                    return
                for windows in left:
                    self.terminate(windows)
            except Exception as error:
                # What is there isn't known, so this isn't done.
                failure = error
            time.sleep(0.05)
        raise Problem("what the agent started could not all be ended") from failure


def end():
    """Ends everything this program started. It first gets a moment to save what it has."""
    everything = tree_of(os.getpid())[1:]
    for name, patience in ((signal.SIGTERM, 5), (signal.SIGKILL, 0)):
        for pid in everything:
            with contextlib.suppress(OSError):
                os.kill(pid, name)
        until = time.time() + patience
        while time.time() < until and any(map(is_there, everything)):
            time.sleep(0.05)


def wait_for(agent):
    """Waits for the agent. Whatever else ends below this program meanwhile is let go: until its parent has heard of it, an
    ended program still looks as if it were there, and the agent would wait for one that it has stopped."""
    while hasattr(os, "waitid"):
        ended = os.waitid(os.P_ALL, 0, os.WEXITED | os.WNOWAIT).si_pid
        if ended == agent.pid:
            break
        with contextlib.suppress(ChildProcessError):
            os.waitpid(ended, 0)
    return agent.wait()


def is_there(pid):
    try:
        os.kill(pid, 0)
    except OSError:
        return False
    # One that has ended counts as there until its parent has heard of it.
    state = subprocess.run(["ps", "-o", "stat=", "-p", str(pid)], stdout=subprocess.PIPE).stdout.strip()
    return bool(state) and not state.startswith(b"Z")


def take_seat(name, pid):
    """One agent works in a folder at a time. An earlier one whose connection was lost has to leave first."""
    os.makedirs(os.path.join(HOME, "seats"), exist_ok=True)
    seat = open(os.path.join(HOME, "seats", name), "a+")
    until = time.time() + 60
    while True:
        try:
            fcntl.flock(seat, fcntl.LOCK_EX | fcntl.LOCK_NB)
            break
        except OSError:
            if time.time() > until:
                raise Problem("another agent is still at work in this folder")
            seat.seek(0)
            earlier = seat.read().strip()
            if earlier:
                with contextlib.suppress(OSError):
                    os.kill(int(earlier), signal.SIGTERM)
            time.sleep(0.2)
    seat.seek(0)
    seat.truncate()
    # Only an agent can be asked to leave.
    seat.write(str(pid or ""))
    seat.flush()
    return seat


def run(job):
    """Runs the agent. It ends together with the connection, because nobody could hear or stop it after that."""
    # On Windows a login shell goes to the home folder unless it is told to stay. A model's command runs in one.
    env = {**os.environ, "CHERE_INVOKING": "1", **job["env"]}
    if "CLAUDE_CONFIG_DIR" in job["env"]:
        env["CLAUDE_CONFIG_DIR"] = ROOT + job["env"]["CLAUDE_CONFIG_DIR"]
        make_folder(env["CLAUDE_CONFIG_DIR"])
    seat = take_seat(job["name"], os.getpid())
    if shutil.which("tmux") and not ROOT:
        # Whoever stops machines without work takes one with an open terminal session as busy. An agent that waits for
        # an answer looks like no work.
        still_here = f"while kill -0 {os.getpid()} 2>/dev/null; do sleep 15; done"
        subprocess.run(["tmux", "new-session", "-d", "-s", "nb-" + job["name"], still_here], stdin=subprocess.DEVNULL,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    with contextlib.suppress(AttributeError):
        # PR_SET_CHILD_SUBREAPER: what the agent started stays below this program when the agent ends first.
        ctypes.CDLL(None).prctl(36, 1, 0, 0, 0)
    # Before the agent starts, so that it is in there from its first moment.
    job_there = None
    if sys.platform == "cygwin":
        # Without one the agent runs all the same, and nothing is cleaned up after it.
        try:
            job_there = Job()
        except Exception:
            note_failure()
    output = Output() if job_there else None
    agent = subprocess.Popen(job["args"], cwd=ROOT + job["folder"], env=env, start_new_session=True,
                             stdout=subprocess.PIPE if output else None)
    copying = output and threading.Thread(target=output.copy, args=(agent.stdout,), daemon=True)
    if copying:
        copying.start()
    ending, winding_down, deciding = [], threading.Event(), threading.RLock()

    def end_job():
        try:
            job_there.end(agent.pid)
        except Exception:
            # The agent at least: nobody watches it any more.
            note_failure()
            agent.kill()

    def leave(*_):
        # Once: a second signal would cut short what they do about the first one.
        with deciding:
            if not ending and not winding_down.is_set():
                ending.append(threading.Thread(target=end_job if job_there else end))
                ending[0].start()

    def is_unheard(patience=0):
        """Whether nobody reads any more what the agent prints."""
        if output:
            time.sleep(patience / 1000)
            return output.is_unheard()
        listener = select.poll()
        # macOS tells nothing to who asks for nothing. Elsewhere, input that waits would count as an answer.
        listener.register(1, select.POLLIN if sys.platform == "darwin" else 0)
        return bool(listener.poll(patience))

    def watch():
        while not is_unheard(5000 if job_there else 1000):
            pass
        leave()

    def sweep(seen):
        try:
            return job_there.sweep(seen)
        except Exception:
            note_failure()
            return {}

    def tidy():
        """An agent stops a command at any time, and goes on."""
        seen = {}
        while True:
            time.sleep(5)
            seen = sweep(seen)

    signal.signal(signal.SIGTERM, leave)
    signal.signal(signal.SIGHUP, leave)
    for each in (watch, tidy) if job_there else (watch,):
        threading.Thread(target=each, daemon=True).start()
    code = wait_for(agent)
    if copying:
        # Its last words first. Nothing can be asked while they are written.
        copying.join(1)
    # The agent itself can notice first that the connection is gone.
    if not ending and (code < 0 or is_unheard()):
        leave()
    # What still holds the output from here on was told to stay. A connection that is lost now ends nothing.
    with deciding:
        winding_down.set()
    # What it started can still be saving something.
    for one in ending:
        one.join()
    if job_there and not ending:
        # The agent stopped its commands when it left.
        seen = sweep({})
        time.sleep(0.5)
        sweep(seen)
    seat.close()
    # A program that was told to stay can hold the agent's output for long.
    while copying and copying.is_alive() and not is_unheard():
        copying.join(1)
    sys.stdout = None
    os._exit(code if code >= 0 else 128 - code)


def main():
    about = json.loads(base64.b64decode(sys.argv[2])) if len(sys.argv) > 2 else None
    # Git would look at these instead of the folder it is called for.
    for name in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR"):
        os.environ.pop(name, None)
    # The sandbox hides this folder from what happens at home, which doesn't need it.
    if sys.argv[1] != "snapshot":
        os.makedirs(HOME, exist_ok=True)
    try:
        # At home the names of files come along, which can be too many for an argument.
        about = json.load(sys.stdin) if sys.argv[1] == "snapshot" else about
        said = {"hello": hello, "take": take, "give": give, "run": run, "forget": forget,
                "snapshot": snapshot_at_home}[sys.argv[1]](about)
    except (Problem, OSError, subprocess.CalledProcessError) as problem:
        sys.exit(f"{problem}")
    if said is not None:
        print(json.dumps(said))


if __name__ == "__main__":
    main()
