//! What runs on this computer for a chat that goes into a container. From then on the container writes the chat's files, and a
//! web server that loads them again would run them here.
use super::*;
use crate::pty::ShellKey;
use portable_pty::CommandBuilder;

/// The same again and again, as a web server does that loads what changed.
// A fresh sleep process on every tick would correctly invalidate the permission.
// Wait on an empty pipe using shell builtins so the server stays one process.
const SERVE: &str = r#"if [ -z "$BASH_VERSION" ]; then exec bash "$0" "$@"; fi
exec 3<>tick
while :; do
    [ ! -e new ] || : > "$1"
    read -t 1 -u 3 tick
done
"#;
/// Starts something that nobody can tell the owner of: it has no parent, a session of its own and no environment.
const AWAY: &str = "env -i PATH=/usr/bin:/bin perl -MPOSIX -e 'fork and exit; POSIX::setsid(); exec @ARGV' sh serve.sh";

impl Chat {
    async fn with_server() -> Self {
        Self::with_server_in(app().await).await
    }

    async fn with_server_in(app: App) -> Self {
        let chat = Self::with(app).await;
        assert!(Command::new("mkfifo").arg(chat.here.join("tick")).status().unwrap().success());
        std::fs::write(chat.here.join("serve.sh"), SERVE).unwrap();
        std::fs::write(chat.here.join("new"), "").unwrap();
        chat
    }

    fn ran(&self, by: &str) -> bool {
        self.here.join(by).exists()
    }

    async fn all_run_here(&self, all: &[&str]) {
        self.app.until("all of them run here", |_| all.iter().all(|by| self.ran(by))).await;
    }

    /// Which of them load what is written from here on.
    async fn still_run(&self, all: &[&str]) -> Vec<String> {
        for by in all {
            std::fs::remove_file(self.here.join(by)).unwrap();
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
        // On a busy computer one that goes on can take longer than that.
        let go_on: Vec<&str> = all.iter().filter(|by| !self.at_work(by).is_empty()).copied().collect();
        self.all_run_here(&go_on).await;
        all.iter().filter(|by| self.ran(by)).map(|by| by.to_string()).collect()
    }

    /// The numbers of those with that name. Each test has files with the names of others, so only what works in this folder.
    fn at_work(&self, by: &str) -> Vec<String> {
        let found = Command::new("pgrep").args(["-f", &format!("serve.sh {by}$")]).output().unwrap().stdout;
        let is_here =
            |pid: &str| nb_core::started::works_in(pid.parse().unwrap()).is_some_and(|at| at == self.here.canonicalize().unwrap());
        String::from_utf8(found).unwrap().lines().filter(|pid| is_here(pid)).map(String::from).collect()
    }

    fn terminal(&self, name: &str, program: &str, args: &[&str]) -> ShellKey {
        let key = (self.app.project_id.clone(), name.to_string());
        let mut typed = CommandBuilder::new(program);
        typed.args(args);
        // Not what the person has set up for theirs.
        typed.env("HOME", &self.app.workspace);
        drop(crate::pty::run_program(&key, typed, &self.here).unwrap());
        key
    }

    /// Runs it like something of the person's own that NB Code knows nothing about.
    fn run_away(&self, by: &str) {
        let done = Command::new("/bin/sh").args(["-c", &format!("{AWAY} {by}")]).current_dir(&self.here).status().unwrap();
        assert!(done.success());
    }

    fn end_away(&self, by: &str) {
        for pid in self.at_work(by) {
            // One that a shell only started for a moment can be gone by now.
            let is_killed = Command::new("kill").args(["-9", &pid]).status().unwrap().success();
            assert!(is_killed || !self.at_work(by).contains(&pid), "{pid} goes on");
        }
    }

    async fn into_container(&self) -> (StatusCode, Value) {
        self.move_to(json!({ "kind": "container" })).await
    }

    /// The same after the person said yes to what `asked` shows.
    async fn into_container_anyway(&self, asked: &Value) -> (StatusCode, Value) {
        let url = format!("{}/api/threads/{}/environment", self.app.base, self.app.thread_id);
        let yes = json!({ "environment": { "kind": "container" }, "goes_on": asked["goes_on"] });
        let reply = own_client().put(url).json(&yes).send().await.unwrap();
        (reply.status(), reply.json().await.unwrap())
    }

    /// Runs it as a command of the chat's agent that has let go of it.
    async fn leave_running(&self, command: &str) {
        let mut shell = tokio::process::Command::new("/bin/sh");
        shell.args(["-c", &format!("nohup {command} >/dev/null 2>&1 &")]).current_dir(&self.here).process_group(0);
        shell.env(nb_core::started::THREAD, &self.app.thread_id);
        nb_core::started::start(&mut shell).unwrap().wait().await.unwrap();
    }

    /// As NB Code leaves it when it ends in the middle of the move.
    fn cut_off(&self) {
        let place = r#"{"kind":"container","unfinished":true}"#;
        self.app.state.store.set_thread_execution_env(&self.app.thread_id, "container", Some(place)).unwrap();
    }

    fn place(&self) -> Value {
        let thread = self.app.state.store.get_thread(&self.app.thread_id).unwrap().unwrap();
        serde_json::from_str(&thread.execution_env.unwrap()).unwrap()
    }

    /// Its agent's own name for the conversation.
    fn conversation(&self) -> Option<String> {
        self.app.state.store.get_thread(&self.app.thread_id).unwrap().unwrap().provider_session_id
    }

    fn works_in_container(&self) -> bool {
        crate::environments::Environment::of(&self.app.state.store.get_thread(&self.app.thread_id).unwrap().unwrap()).is_container()
    }

    /// What NB Code last wrote into the chat itself.
    fn note(&self) -> String {
        self.app.timeline().into_iter().rfind(|line| line.role == "epoch_divider").map(|line| line.content).unwrap_or_default()
    }
}

#[tokio::test]
async fn what_ran_here_ends_when_the_chat_goes_into_a_container() {
    let chat = Chat::with_server().await;
    let served = json!({ "actions": { "serve": { "name": "Serve", "command": "sh serve.sh by-action" } } });
    std::fs::write(chat.here.join("nb.json"), served.to_string()).unwrap();
    let place = crate::project_actions::Place::of(&chat.app.state, &chat.app.project_id, Some(&chat.app.thread_id)).unwrap();
    crate::project_actions::agree(&chat.app.state, &place, place.file().action("serve").unwrap()).unwrap();
    crate::project_actions::start(&chat.app.state, &place, "serve", nb_core::SandboxMode::Off).await.unwrap();
    chat.terminal("mine", "/bin/sh", &["serve.sh", "by-terminal"]);
    let here = crate::stand_in::in_script(&chat.here);
    // One keeps going when its terminal is gone, and one has a session of its own.
    let builds = format!(
        "(cd {here}; nohup sh serve.sh by-agent >/dev/null 2>&1 &)
         (cd {here}; exec perl -MPOSIX -e 'POSIX::setsid(); exec @ARGV' sh serve.sh by-session >/dev/null 2>&1) &\n{BUILDS}"
    );
    let _claude = Agent::install(&chat.app, "builder", "claude_cli", &builds);
    chat.app.thread("send", json!({ "content": "build it" })).await;
    let left = || nb_providers::left_running(&chat.app.thread_id).len();
    chat.app.until("the build is left running", |a| !a.state.is_busy(&a.thread_id) && left() == 1).await;
    let all = ["by-action", "by-terminal", "by-agent", "by-session"];
    chat.all_run_here(&all).await;

    let (status, moved) = chat.into_container().await;
    assert_eq!(status, StatusCode::OK, "{moved}");
    assert_eq!(left(), 0);
    assert_eq!(chat.still_run(&all).await, [""; 0]);
    let last = crate::project_actions::last_run(&chat.app.state, &place, "serve").unwrap();
    assert_eq!(last.status, nb_core::RunStatus::Stopped);
    assert!(chat.note().contains("has ended: Serve, Build the app, a terminal"), "{}", chat.note());
}

#[tokio::test]
async fn what_was_told_to_outlive_its_terminal_ends_too() {
    for shell in [["/bin/bash", "--norc", "-i"], ["/bin/zsh", "-f", "-i"]] {
        if !std::path::Path::new(shell[0]).exists() {
            continue;
        }
        let chat = Chat::with_server().await;
        let key = chat.terminal("mine", shell[0], &shell[1..]);
        for line in [
            "nohup sh serve.sh by-nohup >/dev/null 2>&1 &",
            "sh serve.sh by-disown & disown",
            // Its parent is gone at once.
            "(sh serve.sh by-orphan &)",
            "sh serve.sh by-shell",
        ] {
            crate::pty::type_in(&key, &format!("{line}\n"));
        }
        let all = ["by-nohup", "by-disown", "by-orphan", "by-shell"];
        chat.all_run_here(&all).await;
        let (status, moved) = chat.into_container().await;
        assert_eq!(status, StatusCode::OK, "{moved}");
        assert_eq!(chat.still_run(&all).await, [""; 0], "{}", shell[0]);
        assert!(chat.note().ends_with("has ended: a terminal."), "{}", chat.note());
    }
}

#[tokio::test]
async fn what_nb_code_did_not_start_is_asked_about_and_left_alone() {
    let chat = Chat::with_server().await;
    chat.terminal("mine", "/bin/sh", &["serve.sh", "by-terminal"]);
    chat.run_away("by-other");
    let all = ["by-terminal", "by-other"];
    chat.all_run_here(&all).await;

    let (status, asked) = chat.into_container().await;
    assert_eq!(status, StatusCode::LOCKED, "{asked}");
    assert!(asked["error"].as_str().unwrap().contains("sh serve.sh"), "{asked}");
    assert!(!chat.works_in_container());
    assert_eq!(chat.still_run(&all).await, all, "nothing ends before the yes");

    let (status, moved) = chat.into_container_anyway(&asked).await;
    assert_eq!(status, StatusCode::OK, "{moved}");
    assert!(chat.works_in_container());
    chat.all_run_here(&["by-other"]).await;
    assert_eq!(chat.still_run(&["by-other"]).await, ["by-other"]);
    assert!(chat.note().contains("still runs") && chat.note().contains("sh serve.sh"), "{}", chat.note());
    chat.end_away("by-other");
}

#[tokio::test]
async fn a_yes_counts_only_for_what_was_shown() {
    let chat = Chat::with_server().await;
    chat.run_away("by-other");
    chat.all_run_here(&["by-other"]).await;
    let (status, first) = chat.into_container().await;
    assert_eq!((status, first["goes_on"].as_array().map(Vec::len)), (StatusCode::LOCKED, Some(1)), "{first}");
    // A yes to losing what is in a container is one to something else.
    let path = format!("/api/threads/{}/environment", chat.app.thread_id);
    let lose_it = json!({ "environment": { "kind": "container" }, "anyway": true });
    let (status, why) = chat.call(reqwest::Method::PUT, &path, lose_it, false).await;
    assert_eq!(status, StatusCode::LOCKED, "{why}");

    // This one begins while the person reads the question.
    chat.run_away("by-late");
    let all = ["by-other", "by-late"];
    chat.all_run_here(&all).await;
    let (status, second) = chat.into_container_anyway(&first).await;
    assert_eq!((status, second["goes_on"].as_array().map(Vec::len)), (StatusCode::LOCKED, Some(2)), "{second}");
    assert!(!chat.works_in_container());
    // What has ended meanwhile is no reason to ask again.
    chat.end_away("by-other");
    let (status, moved) = chat.into_container_anyway(&second).await;
    assert_eq!(status, StatusCode::OK, "{moved}");
    assert_eq!(chat.still_run(&["by-late"]).await, ["by-late"]);
    chat.end_away("by-late");
}

/// What the person reads for the editor. Where an app doesn't say its name, that is its program and the file it began with.
const EDITOR: &str = if cfg!(target_os = "macos") { "Editor (" } else { "Editor libX11.so.6 (" };

/// Stands in for an editor or a browser, with something that it starts itself.
struct Editor {
    app: PathBuf,
    start: String,
}

impl Editor {
    fn made_for(chat: &Chat) -> Self {
        let app = chat.app.workspace.with_extension("apps").join("Editor.app/Contents/MacOS/Editor");
        std::fs::create_dir_all(app.parent().unwrap()).unwrap();
        // On Linux an app is known by what it draws its windows with.
        let library = app.with_file_name("libX11.so.6");
        std::fs::write(&library, "drawing").unwrap();
        // One without a window has a helper that isn't told so and ends a little later, as Chrome has.
        let code = r#"#include <fcntl.h>
            #include <signal.h>
            #include <sys/mman.h>
            #include <unistd.h>
            void last(int signal) { usleep(400000); _exit(0); }
            int main(int count, char **words) {
                signal(SIGHUP, SIG_DFL);
                signal(SIGTERM, SIG_DFL);
                mmap(0, 1, PROT_READ, MAP_PRIVATE, open(words[1], O_RDONLY), 0);
                if (!fork()) execlp("sh", "sh", "serve.sh", "by-app", (char *)0);
                if (count > 2 && !fork()) execl(words[0], "Helper", words[1], (char *)0);
                if (words[0][0] == 'H') signal(SIGTERM, last);
                sleep(1200);
            }"#;
        std::fs::write(app.with_extension("c"), code).unwrap();
        assert!(Command::new("cc").arg("-o").arg(&app).arg(app.with_extension("c")).status().unwrap().success());
        let start = format!("{} {}", crate::stand_in::in_script(&app), crate::stand_in::in_script(&library));
        Self { app, start }
    }

    fn count(&self) -> usize {
        Self::running(&self.app.display().to_string())
    }

    fn helpers(&self) -> usize {
        Self::running(&format!("Helper {}", self.app.parent().unwrap().display()))
    }

    fn running(begins_with: &str) -> usize {
        let found = Command::new("pgrep").arg("-f").arg(format!("^{begins_with}")).output().unwrap().stdout;
        String::from_utf8(found).unwrap().lines().count()
    }

    /// As the person does it.
    async fn close(&self, chat: &Chat) {
        assert!(Command::new("pkill").arg("-9").arg("-f").arg(&self.app).status().unwrap().success());
        chat.end_away("by-app");
        chat.app.until("it is closed", |_| self.count() == 0).await;
    }
}

#[tokio::test]
async fn an_app_that_an_agent_opened_is_only_asked_about() {
    let chat = Chat::with_server().await;
    let editor = Editor::made_for(&chat);
    let start = &editor.start;
    chat.leave_running(start).await;
    chat.leave_running("sh serve.sh by-agent").await;
    chat.all_run_here(&["by-app", "by-agent"]).await;
    // Another one is still held by the script that opened it.
    std::fs::write(chat.here.join("opens.sh"), format!("{start} &\nwait\n")).unwrap();
    chat.leave_running("sh opens.sh").await;
    chat.app.until("both are open", |_| editor.count() == 2).await;

    let (status, asked) = chat.into_container().await;
    assert_eq!(status, StatusCode::LOCKED, "{asked}");
    let why = asked["error"].as_str().unwrap();
    assert!(why.contains("Editor ") && why.contains("sh serve.sh ("), "{why}");
    assert_eq!(why.matches("Editor").count(), 2, "{why}");
    assert_eq!(editor.count(), 2, "they are only asked about");
    let (status, moved) = chat.into_container_anyway(&asked).await;
    assert_eq!(status, StatusCode::OK, "{moved}");
    assert_eq!(editor.count(), 2, "they go on");
    assert_eq!(chat.still_run(&["by-app", "by-agent"]).await, ["by-app"]);
    editor.close(&chat).await;
}

/// The ways to open something from a chat that ends with it.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Way {
    Terminal,
    Action,
    Agent,
}

impl Chat {
    /// Runs `script` like that.
    async fn run_from(&self, from: Way, script: &str) -> Option<Agent> {
        std::fs::write(self.here.join("opens.sh"), format!("{script}\n")).unwrap();
        match from {
            Way::Terminal => drop(self.terminal("mine", "/bin/sh", &["opens.sh"])),
            Way::Action => {
                let opens = json!({ "actions": { "open": { "name": "Open", "command": "sh opens.sh" } } });
                std::fs::write(self.here.join("nb.json"), opens.to_string()).unwrap();
                let place = crate::project_actions::Place::of(&self.app.state, &self.app.project_id, Some(&self.app.thread_id)).unwrap();
                crate::project_actions::agree(&self.app.state, &place, place.file().action("open").unwrap()).unwrap();
                crate::project_actions::start(&self.app.state, &place, "open", nb_core::SandboxMode::Off).await.unwrap();
            }
            Way::Agent => {
                let here = crate::stand_in::in_script(&self.here);
                let builds = format!("(cd {here}; exec sh opens.sh >/dev/null 2>&1) &\n{BUILDS}");
                let claude = Agent::install(&self.app, "builder", "claude_cli", &builds);
                self.app.thread("send", json!({ "content": "open it" })).await;
                let is_left = |app: &App| !app.state.is_busy(&app.thread_id) && nb_providers::left_running(&app.thread_id).len() == 1;
                self.app.until("it is left running", is_left).await;
                return Some(claude);
            }
        }
        None
    }

    /// Whether what `run_from` started is still there.
    fn is_open_from(&self, from: Way) -> bool {
        match from {
            Way::Terminal => crate::pty::has_open_in(&self.here),
            Way::Action => !crate::project_actions::at_work_in(&self.app.state, &self.here).is_empty(),
            Way::Agent => nb_providers::left_running(&self.app.thread_id).len() == 1,
        }
    }
}

#[tokio::test]
async fn an_app_that_would_close_with_the_chat_keeps_it_here() {
    for from in [Way::Terminal, Way::Action, Way::Agent] {
        let chat = Chat::with_server().await;
        let editor = Editor::made_for(&chat);
        let _claude = chat.run_from(from, &format!("sh serve.sh by-script &\n{} &\nwait", editor.start)).await;
        chat.terminal("other", "/bin/sh", &["serve.sh", "by-terminal"]);
        let all = ["by-script", "by-app", "by-terminal"];
        chat.all_run_here(&all).await;
        let (status, refused) = chat.into_container().await;
        assert_eq!(status, StatusCode::CONFLICT, "{from:?} {refused}");
        let why = refused["error"].as_str().unwrap();
        assert!(why.starts_with(&format!("This was opened from this chat and would close with it: {EDITOR}")), "{why}");
        assert!(why.ends_with("). Save your work there and close it, then try again.") && why.matches('(').count() == 1, "{why}");
        assert_eq!(refused.get("goes_on"), None, "a yes would not help");
        assert!(!chat.works_in_container() && chat.is_open_from(from), "{from:?}");
        assert_eq!(chat.still_run(&all).await, all, "{from:?}");
        // Nobody can say yes to it either.
        let anyway = json!({ "goes_on": [{ "pid": 1, "started": "2026-12-26T00:00:00Z" }] });
        assert_eq!(chat.into_container_anyway(&anyway).await.0, StatusCode::CONFLICT);
        assert_eq!(editor.count(), 1);

        editor.close(&chat).await;
        let (status, moved) = chat.into_container().await;
        assert_eq!(status, StatusCode::OK, "{from:?} {moved}");
        assert_eq!(chat.still_run(&["by-script", "by-terminal"]).await, [""; 0], "{from:?}");
    }
}

#[tokio::test]
async fn a_browser_without_a_window_ends_without_a_word() {
    for from in [Way::Terminal, Way::Action, Way::Agent] {
        let chat = Chat::with_server().await;
        let editor = Editor::made_for(&chat);
        let _claude = chat.run_from(from, &format!("{} --headless=new &\nwait", editor.start)).await;
        chat.leave_running(&format!("{} --headless", editor.start)).await;
        chat.app.until("both run", |_| (editor.count(), editor.helpers()) == (2, 2) && chat.ran("by-app")).await;
        let (status, moved) = chat.into_container().await;
        assert_eq!(status, StatusCode::OK, "{from:?} {moved}");
        assert_eq!((editor.count(), editor.helpers(), chat.still_run(&["by-app"]).await.len()), (0, 0, 0), "{from:?}");
    }
}

#[tokio::test]
async fn an_app_that_opens_in_the_end_gets_no_signal() {
    let chat = Chat::with_server().await;
    let editor = Editor::made_for(&chat);
    // It opens the app when it is told to end, and stays. Ending it by force would end everything in its group.
    let script = format!("trap 'touch told' HUP TERM\ntouch ready\nuntil [ -e told ]; do sleep 0.05; done\n{} &\nwait\nwait", editor.start);
    chat.run_from(Way::Action, &script).await;
    chat.terminal("other", "/bin/sh", &["serve.sh", "by-terminal"]);
    chat.all_run_here(&["ready", "by-terminal"]).await;
    let (status, refused) = chat.into_container().await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert!(refused["error"].as_str().unwrap().contains("would close with it: Editor"), "{refused}");
    assert!(!chat.works_in_container() && !chat.container().exists());
    assert_eq!(editor.count(), 1);
    assert_eq!(chat.still_run(&["by-app", "by-terminal"]).await, ["by-app"]);
    // The action goes on as well, so it isn't among them.
    assert!(chat.is_open_from(Way::Action) && chat.note().ends_with("has ended: a terminal."), "{}", chat.note());
    editor.close(&chat).await;
    let (status, moved) = chat.into_container().await;
    assert_eq!(status, StatusCode::OK, "{moved}");
}

#[tokio::test]
async fn a_chat_that_never_got_into_its_container_keeps_its_terminals_when_it_stays_here() {
    let chat = Chat::with_server().await;
    let editor = Editor::made_for(&chat);
    chat.run_from(Way::Terminal, &format!("{} &\nwait", editor.start)).await;
    chat.all_run_here(&["by-app"]).await;
    chat.cut_off();
    let (status, moved) = chat.move_to(json!({ "kind": "worktree" })).await;
    assert_eq!(status, StatusCode::OK, "{moved}");
    assert!(!chat.works_in_container() && chat.is_open_from(Way::Terminal));
    assert_eq!(chat.still_run(&["by-app"]).await, ["by-app"]);
    // It is a chat of this computer again: a new terminal opens here, and the next move looks at the old one.
    let place = crate::project_actions::Place::of(&chat.app.state, &chat.app.project_id, Some(&chat.app.thread_id)).unwrap();
    assert!(place.container(&chat.app.state).unwrap().is_none());
    let (status, refused) = chat.into_container().await;
    assert!(status == StatusCode::CONFLICT && refused["error"].as_str().unwrap().contains(EDITOR), "{refused}");
    editor.close(&chat).await;
    let (status, moved) = chat.into_container().await;
    assert_eq!(status, StatusCode::OK, "{moved}");
    assert!(!chat.is_open_from(Way::Terminal));
}

#[tokio::test]
async fn what_nb_code_runs_itself_in_the_folder_is_waited_for_or_ends() {
    let chat = Chat::with_server().await;
    // Such as a server with tools, which is started for the folder and not for the chat.
    let mut tools = tokio::process::Command::new("/bin/sh");
    let mut tools = nb_core::started::start(tools.args(["serve.sh", "by-tools"]).current_dir(&chat.here).process_group(0)).unwrap();
    // Such as a Git.
    let mut git = Command::new("sleep").arg("2").current_dir(&chat.here).spawn().unwrap();
    chat.all_run_here(&["by-tools"]).await;
    let (status, moved) = chat.into_container().await;
    assert_eq!(status, StatusCode::OK, "{moved}");
    assert!(tools.try_wait().unwrap().is_some());
    assert!(git.try_wait().unwrap().is_some_and(|end| end.success()), "it was not cut off");
}

#[tokio::test]
async fn a_container_does_not_start_before_a_move_that_was_cut_off_is_finished() {
    let chat = Chat::with_server().await;
    chat.leave_running("sh serve.sh by-agent").await;
    chat.run_away("by-other");
    chat.all_run_here(&["by-agent", "by-other"]).await;
    chat.cut_off();

    chat.ask("true").await;
    assert!(!chat.container().exists());
    let why = chat.status().await["detail"].as_str().unwrap().to_string();
    assert!(why.contains("sh serve.sh (") && why.ends_with("choose it again."), "{why}");
    assert_eq!(chat.still_run(&["by-agent", "by-other"]).await, ["by-other"]);
    // Nothing else gets into the container either.
    let place = crate::project_actions::Place::of(&chat.app.state, &chat.app.project_id, Some(&chat.app.thread_id)).unwrap();
    assert!(place.container(&chat.app.state).is_err());

    // The person chooses it again, and is asked the same.
    let (status, asked) = chat.into_container().await;
    assert_eq!(status, StatusCode::LOCKED, "{asked}");
    assert_eq!(chat.place()["unfinished"], true);
    let (status, moved) = chat.into_container_anyway(&asked).await;
    assert_eq!(status, StatusCode::OK, "{moved}");
    assert_eq!(chat.place(), json!({ "kind": "container" }));
    chat.end_away("by-other");

    // With nothing to ask about, the next message finishes it by itself.
    chat.leave_running("sh serve.sh by-agent").await;
    chat.all_run_here(&["by-agent"]).await;
    chat.cut_off();
    chat.ask("true").await;
    assert!(chat.container().exists(), "{:?}", chat.app.said());
    assert_eq!(chat.place(), json!({ "kind": "container" }));
    assert_eq!(chat.still_run(&["by-agent"]).await, [""; 0]);
}

#[tokio::test]
async fn a_chat_that_cannot_be_put_back_does_not_start_its_container() {
    let chat = Chat::with_server_in(app_on_disk().await).await;
    let database = rusqlite::Connection::open(chat.app.workspace.join("nb.sqlite")).unwrap();
    let full =
        "CREATE TRIGGER full BEFORE UPDATE OF runs_on ON threads WHEN NEW.runs_on = '' BEGIN SELECT RAISE(ABORT, 'the disk is full'); END";
    database.execute_batch(full).unwrap();
    std::fs::write(chat.here.join("stays.sh"), "trap '' HUP TERM\n. ./serve.sh\n").unwrap();
    chat.terminal("mine", "/bin/sh", &["stays.sh", "by-terminal"]);
    chat.all_run_here(&["by-terminal"]).await;
    let begins = async {
        chat.app.until("the move is written down", |_| chat.works_in_container()).await;
        chat.run_away("by-late");
    };
    let ((status, why), ()) = tokio::join!(chat.into_container(), begins);
    assert!(!status.is_success() && why["error"].as_str().unwrap().contains("the disk is full"), "{status} {why}");
    chat.ask("true").await;
    assert!(!chat.container().exists());
    chat.end_away("by-late");
    chat.ask("true").await;
    assert!(chat.container().exists(), "{:?}", chat.app.said());
}

#[tokio::test]
async fn a_chat_stays_here_when_something_new_runs_in_the_end() {
    let chat = Chat::with_server().await;
    // It only ends by force, which takes a while.
    std::fs::write(chat.here.join("stays.sh"), "trap '' HUP TERM\n. ./serve.sh\n").unwrap();
    chat.terminal("mine", "/bin/sh", &["stays.sh", "by-terminal"]);
    chat.all_run_here(&["by-terminal"]).await;
    chat.app.state.store.set_thread_provider_session(&chat.app.thread_id, "talk-1", Some("claude_cli")).unwrap();
    let moving = chat.into_container();
    let begins = async {
        chat.app.until("the move is written down", |_| chat.works_in_container()).await;
        chat.run_away("by-late");
    };
    let ((status, why), ()) = tokio::join!(moving, begins);
    assert_eq!(status, StatusCode::LOCKED, "{why}");
    assert!(why["error"].as_str().unwrap().contains("sh serve.sh"), "{why}");
    assert!(!chat.works_in_container() && !chat.container().exists());
    assert_eq!(chat.conversation().as_deref(), Some("talk-1"), "its agent goes on here");
    assert_eq!(chat.still_run(&["by-terminal", "by-late"]).await, ["by-late"]);
    assert!(chat.note().ends_with("has ended: a terminal."), "{}", chat.note());

    chat.end_away("by-late");
    let (status, moved) = chat.into_container().await;
    assert_eq!(status, StatusCode::OK, "{moved}");
    assert_eq!(chat.conversation(), None);
}

#[tokio::test]
async fn a_chat_with_helpers_at_work_stays_here_and_what_they_left_ends() {
    let chat = Chat::with_server().await;
    let worktrees = chat.app.workspace.with_extension("helpers");
    let lane = with_test_worktrees_root(worktrees, chat.app.helper("Write the report")).await.unwrap();
    chat.app.until_asked(1).await;
    let (status, why) = chat.into_container().await;
    assert_eq!(status, StatusCode::CONFLICT, "{why}");
    assert!(why["error"].as_str().unwrap().contains("Helpers of this chat") && !chat.works_in_container(), "{why}");

    crate::orchestrator::cancel_subagent_lane_cascade(&chat.app.state, &lane.id).unwrap();
    chat.app.until("it has stopped", |a| !a.state.running_lanes.read().unwrap().contains_key(&lane.id)).await;
    // As a command of its agent starts.
    let mut command = tokio::process::Command::new("/bin/sh");
    command.args(["-c", "nohup sh serve.sh by-helper >/dev/null 2>&1 &"]).current_dir(&chat.here).process_group(0);
    command.env(nb_core::started::THREAD, &chat.app.thread_id).env(nb_core::started::LANE, &lane.id);
    nb_core::started::start(&mut command).unwrap().wait().await.unwrap();
    chat.all_run_here(&["by-helper"]).await;
    let (status, moved) = chat.into_container().await;
    assert_eq!(status, StatusCode::OK, "{moved}");
    assert_eq!(chat.still_run(&["by-helper"]).await, [""; 0]);
}

#[tokio::test]
async fn what_an_agent_started_in_another_folder_goes_on() {
    let chat = Chat::with_server().await;
    let elsewhere = chat.app.workspace.with_extension("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    assert!(Command::new("mkfifo").arg(elsewhere.join("tick")).status().unwrap().success());
    std::fs::copy(chat.here.join("serve.sh"), elsewhere.join("serve.sh")).unwrap();
    // As a browser that it opened for the person: that was given the same.
    let start = |args: &[&str]| {
        let mut command = tokio::process::Command::new("/bin/sh");
        command.args(args).current_dir(&elsewhere).process_group(0).env(nb_core::started::THREAD, &chat.app.thread_id);
        nb_core::started::start(&mut command).unwrap()
    };
    let mut other = start(&["serve.sh", "by-other"]);
    let mut about_it = start(&["serve.sh", chat.here.join("by-word").to_str().unwrap()]);
    let (status, asked) = chat.into_container().await;
    assert_eq!(status, StatusCode::LOCKED, "it was told to work with the chat's folder: {asked}");
    let shown = &asked["goes_on"];
    assert_eq!((shown[0]["pid"].as_u64(), shown.as_array().unwrap().len()), (about_it.id().map(u64::from), 1), "{asked}");
    let (status, moved) = chat.into_container_anyway(&asked).await;
    assert_eq!(status, StatusCode::OK, "{moved}");
    for one in [&mut other, &mut about_it] {
        assert!(one.try_wait().unwrap().is_none());
        one.kill().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_helper_that_starts_while_its_chat_goes_into_a_container_does_not_work_here() {
    let chat = Chat::new().await;
    let (state, project, thread) = (chat.app.state.clone(), chat.app.project_id.clone(), chat.app.thread_id.clone());
    // Whoever starts a helper waits here right before it does.
    let (holds, held) = std::sync::mpsc::channel();
    let (go_on, waits) = std::sync::mpsc::channel::<()>();
    let holder = std::thread::spawn({
        let state = state.clone();
        move || {
            let _running = state.running_lanes.read().unwrap();
            holds.send(()).unwrap();
            let _ = waits.recv_timeout(Duration::from_secs(20));
        }
    });
    held.recv().unwrap();
    let starting = tokio::spawn({
        let (state, project, thread) = (state.clone(), project.clone(), thread.clone());
        async move {
            let (role, title) = (nb_core::AgentRole::Scout, "Look around".to_string());
            let provider = Some("scripted".to_string());
            crate::orchestrator::spawn_subagent_lane(
                state,
                &project,
                Some(thread),
                None,
                role,
                title,
                "Look".into(),
                provider,
                None,
                None,
                vec![],
            )
            .await
        }
    });
    chat.app.until("the helper is written down", |a| !a.state.store.lanes_of_thread(&a.thread_id).unwrap().is_empty()).await;
    let place: crate::environments::Environment = serde_json::from_value(json!({ "kind": "container" })).unwrap();
    place.save(&state, &thread).unwrap();
    go_on.send(()).unwrap();
    holder.join().unwrap();
    let lane = starting.await.unwrap().unwrap();
    chat.app.until_lane(&lane.id, "failed").await;
    assert!(chat.app.model.prompts.lock().unwrap().is_empty(), "it never worked");
}
