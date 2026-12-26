use super::*;
use std::fs;

struct Computer {
    home: PathBuf,
    folders: Folders,
}

impl Drop for Computer {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.home);
    }
}

fn computer() -> Computer {
    let _ = nb_providers::sandbox::sandbox_status();
    let home = std::env::temp_dir().join(nb_core::new_id("nb-skills"));
    fs::create_dir_all(home.join("claude")).unwrap();
    #[cfg(unix)]
    let home = home.canonicalize().unwrap();
    let place = |agents: &'static [&'static str], at: &str, own| Place { agents, folder: home.join(at), own };
    let places = vec![
        place(&["Codex", "others"], "agents/skills", false),
        place(&["Claude Code"], "claude/skills", true),
        place(&["Antigravity"], "none/skills", true),
    ];
    Computer { folders: Folders { places, nb: home.join("nb"), others: Some(home.join("agents/lock.json")) }, home }
}

impl Computer {
    fn write(&self, file: &str, text: &str) {
        let file = self.home.join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.home.join(file)).unwrap_or_else(|e| panic!("{file}: {e}"))
    }

    fn skill(&self, name: &str) -> Skill {
        self.folders.list().into_iter().find(|skill| skill.name == name).unwrap_or_else(|| panic!("no {name}"))
    }

    /// What was put aside of this file, in the order of its text.
    fn aside(&self, file: &str) -> Vec<String> {
        let all = fs::read_dir(self.home.join("nb/skills-old")).unwrap().flatten();
        let mut texts: Vec<String> = all.map(|one| fs::read_to_string(one.path().join(file)).unwrap()).collect();
        texts.sort();
        texts
    }

    fn git(&self, args: &[&str]) {
        let who = ["-c", "user.name=Sam", "-c", "user.email=sam@example.com", "-c", "commit.gpgsign=false"];
        let done = std::process::Command::new("git").current_dir(self.home.join("repo")).args(who).args(args).output().unwrap();
        assert!(done.status.success(), "{args:?}: {}", String::from_utf8_lossy(&done.stderr));
    }

    /// A repository with these files, or its next version.
    fn publish(&self, files: &[(&str, &str)]) {
        let new = !self.home.join("repo/.git").exists();
        for (file, text) in files {
            self.write(&format!("repo/{file}"), text);
        }
        if new {
            self.git(&["init", "-q", "-b", "main"]);
        }
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", "Next"]);
    }

    async fn look(&self) -> Result<Look> {
        let root = if cfg!(windows) { "/" } else { "" };
        let address = Address {
            url: format!("file://{root}{}", self.home.join("repo").display().to_string().replace('\\', "/")),
            branch: None,
            path: String::new(),
            only: None,
        };
        let mut look = Look::at(address, new_folder(&self.folders)).await?;
        look.find().await?;
        Ok(look)
    }

    async fn install(&self, names: &[&str]) -> Result<()> {
        let names: Vec<String> = names.iter().map(|name| (*name).to_string()).collect();
        install(&self.folders, &self.look().await?, &names).await
    }
}

const REVIEW: &str = "---\nname: review\ndescription: Reviews a change\n---\nRead it all.\n";

#[test]
fn the_description_is_read_however_it_is_written() {
    assert_eq!(about(REVIEW), (Some("review".into()), "Reviews a change".into()));
    assert_eq!(
        about("---\ndescription: >-\n  Reviews a change.\n  Use it often.\nname: \"a\"\n---\n"),
        (Some("a".into()), "Reviews a change. Use it often.".into())
    );
    assert_eq!(about("---\r\ndescription: 'It''s: fine'\r\n---\r\n").1, "It''s: fine");
    assert_eq!(about("# No fields\ndescription: not one"), (None, String::new()));
}

#[test]
fn an_address_is_read_the_way_people_have_it() {
    let read = |text: &str| read_address(text).map(|a| (a.url, a.branch.unwrap_or_default(), a.path, a.only.unwrap_or_default()));
    let skills = "https://github.com/acme/skills";
    for (text, branch, path, only) in [
        ("acme/skills", "", "", ""),
        (" https://github.com/acme/skills.git ", "", "", ""),
        ("github.com/acme/skills/", "", "", ""),
        ("https://www.github.com/acme/skills?tab=readme#top", "", "", ""),
        ("https://github.com/acme/skills/tree/main/skills/review", "main", "skills/review", ""),
        ("https://github.com/acme/skills/blob/v2/skills/review/SKILL.md", "v2", "skills/review", ""),
        ("acme/skills@review", "", "", "review"),
        ("https://skills.sh/acme/skills/review", "", "", "review"),
        ("npx -y skills add acme/skills --skill review -g", "", "", "review"),
        ("npx skills@latest add https://github.com/acme/skills -s 'review'", "", "", "review"),
    ] {
        assert_eq!(read(text).unwrap(), (skills.into(), branch.into(), path.into(), only.into()), "{text}");
    }
    assert_eq!(read("https://gitlab.com/acme/tools/skills").unwrap().0, "https://gitlab.com/acme/tools/skills");
    for text in [
        "",
        "review",
        "http://github.com/acme/skills",
        "ext::sh -c touch% /tmp/x",
        "file:///etc",
        "--upload-pack=x/y",
        "acme/--help",
        "https://sam:secret@gitlab.com/acme/skills",
        "https://localhost/acme/skills",
        "https://github.com/acme/skills/tree/--x/skills",
        "https://github.com/acme/skills/tree/main/../../x",
        "git@github.com:acme/skills.git",
    ] {
        assert!(read(text).is_err(), "{text}: {:?}", read(text));
    }
}

#[test]
fn a_skill_is_switched_off_everywhere_and_on_again_as_it_was() {
    let c = computer();
    c.write("agents/skills/review/SKILL.md", REVIEW);
    c.write("claude/skills/mine/SKILL.md", REVIEW);
    link(Path::new("../../agents/skills/review"), &c.home.join("claude/skills/review")).unwrap();
    let review = c.skill("review");
    assert_eq!((review.on, review.agents), (true, vec!["Codex", "others", "Claude Code"]));

    c.folders.switch("review", false).unwrap();
    assert!(!is_there(&c.home.join("agents/skills/review")) && !is_there(&c.home.join("claude/skills/review")));
    let off = c.skill("review");
    assert_eq!((off.on, off.description.as_str(), off.agents.len()), (false, "Reviews a change", 3));
    assert!(c.skill("mine").on, "the others stay");
    assert!(c.folders.switch("review", false).is_err());

    // A program that keeps the folders alike puts its link back.
    link(Path::new("../../agents/skills/review"), &c.home.join("claude/skills/review")).unwrap();
    c.folders.switch("review", true).unwrap();
    assert_eq!(c.read("claude/skills/review/SKILL.md"), REVIEW);
    assert_eq!(c.skill("review").agents.len(), 3);
    for name in ["", "..", "../agents", "a/b", "/etc"] {
        assert!(c.folders.switch(name, false).is_err(), "{name}");
    }
}

#[test]
fn a_skill_that_can_not_be_switched_everywhere_stays_as_it_is() {
    let c = computer();
    c.write("agents/skills/review/SKILL.md", REVIEW);
    c.write("claude/skills/review/SKILL.md", "---\ndescription: Another one\n---\n");
    // Something the person kept there under the same name.
    c.write(c.folders.off(&c.folders.places[1]).join("review/SKILL.md").strip_prefix(&c.home).unwrap().to_str().unwrap(), "Older");
    let said = c.folders.switch("review", false).unwrap_err();
    assert!(format!("{said:#}").contains("in the way"), "{said:#}");
    assert_eq!(c.read("agents/skills/review/SKILL.md"), REVIEW);
    assert_eq!(c.skill("review").agents.len(), 3);
}

#[tokio::test]
async fn a_skill_is_installed_for_all_agents_brought_up_to_date_and_removed() {
    let c = computer();
    c.publish(&[
        ("README.md", "Hello"),
        ("skills/review/SKILL.md", REVIEW),
        ("skills/review/scripts/run.sh", "echo 1\n"),
        (".claude/skills/review/SKILL.md", REVIEW),
        ("skills/plan/SKILL.md", "---\ndescription: Plans\n---\n"),
    ]);
    let look = c.look().await.unwrap();
    let found: Vec<_> = look.found.iter().map(|skill| (skill.name.as_str(), skill.path.as_str())).collect();
    assert_eq!(found, [("plan", "skills/plan"), ("review", "skills/review")], "one that is there twice is one");
    let ready = look.ready(look.skill("review").unwrap()).await.unwrap();
    assert_eq!(files_in(&ready).unwrap(), ["SKILL.md", "scripts/run.sh"]);
    let copy = look.folder.clone();
    drop(look);
    assert!(!copy.exists(), "the copy goes when nobody looks at it");

    c.install(&["review"]).await.unwrap();
    assert_eq!(c.read("claude/skills/review/scripts/run.sh"), "echo 1\n");
    assert!(is_link(&c.home.join("claude/skills/review")) && !c.home.join("none").exists());
    let review = c.skill("review");
    assert_eq!(review.from.as_ref().map(|from| from.path.as_str()), Some("skills/review"));
    assert_eq!(check(&c.folders).await, (vec![], vec![]));

    // Another skill changes, then this one.
    c.publish(&[("skills/plan/SKILL.md", "---\ndescription: Plans better\n---\n")]);
    assert_eq!(check(&c.folders).await.0, Vec::<String>::new(), "only its own folder counts");
    c.publish(&[("skills/review/scripts/run.sh", "echo 2\n")]);
    assert_eq!(check(&c.folders).await.0, ["review"]);
    let update = LookReq { address: None, update: Some("review".into()) };
    let seen = look_at(&c, update).await;
    let changes = seen["changes"]["text"].as_str().unwrap();
    assert!(changes.contains("a/scripts/run.sh b/scripts/run.sh") && changes.contains("-echo 1\n+echo 2"), "{changes}");

    // It is brought up to date where it is, also while it is switched off.
    c.folders.switch("review", false).unwrap();
    let id = seen["id"].as_str().unwrap();
    install(&c.folders, &look_with(id).unwrap(), &["review".into()]).await.unwrap();
    assert!(!c.skill("review").on);
    assert_eq!(c.aside("scripts/run.sh"), ["echo 1\n"], "what was there is kept");
    c.folders.switch("review", true).unwrap();
    assert_eq!(c.read("claude/skills/review/scripts/run.sh"), "echo 2\n");
    assert_eq!(check(&c.folders).await.0, Vec::<String>::new());

    // Someone writes in it, and takes it away twice within a second.
    c.write("agents/skills/review/scripts/run.sh", "mine\n");
    unlink(&c.home.join("claude/skills/review")).unwrap();
    c.write("claude/skills/review/scripts/run.sh", "mine too\n");
    c.folders.remove("review").unwrap();
    assert_eq!(c.aside("scripts/run.sh"), ["echo 1\n", "mine\n", "mine too\n"], "nothing pushes out another one");
    assert!(c.folders.list().is_empty() && !is_there(&c.home.join("claude/skills/review")));
    assert!(c.folders.remove("review").is_err());
}

async fn look_at(c: &Computer, req: LookReq) -> serde_json::Value {
    look(&c.folders, req).await.unwrap()
}

// Git for Windows writes a link as a file with the address in it.
#[cfg(unix)]
#[tokio::test]
async fn a_repository_can_not_reach_beyond_its_own_files() {
    let c = computer();
    c.write("secret.txt", "secret");
    c.publish(&[("skills/bad/SKILL.md", REVIEW), ("skills/good/SKILL.md", REVIEW), ("shared/notes.md", "Shared")]);
    link(&c.home.join("secret.txt"), &c.home.join("repo/skills/bad/notes.md")).unwrap();
    link(Path::new("../../shared/notes.md"), &c.home.join("repo/skills/good/notes.md")).unwrap();
    fs::create_dir_all(c.home.join("repo/skills/link")).unwrap();
    link(&c.home.join("secret.txt"), &c.home.join("repo/skills/link/SKILL.md")).unwrap();
    c.publish(&[]);
    let look = c.look().await.unwrap();
    assert_eq!(
        look.found.iter().map(|skill| skill.name.as_str()).collect::<Vec<_>>(),
        ["bad", "good"],
        "its text is a file of the computer"
    );
    let said = install(&c.folders, &look, &["bad".into()]).await.unwrap_err();
    assert!(format!("{said:#}").contains("leads out of the repository"), "{said:#}");
    assert!(!c.home.join("agents/skills").exists(), "nothing is left of it");
    install(&c.folders, &look, &["good".into()]).await.unwrap();
    assert_eq!(c.read("agents/skills/good/notes.md"), "Shared");
    assert!(!is_link(&c.home.join("agents/skills/good/notes.md")));
}

/// Whoever made the repository chose where its links lead. Not even a look goes there.
#[tokio::test]
async fn a_link_in_a_repository_is_never_followed_out_of_it() {
    let c = computer();
    c.write("home/SKILL.md", REVIEW);
    c.publish(&[("skills/good/SKILL.md", REVIEW)]);
    let look = c.look().await.unwrap();
    assert!(nb_core::outside::copy_of(&look.repo()).is_some());
    let mut folders = vec![c.home.join("home")];
    if cfg!(windows) {
        // Windows signs in there as soon as somebody looks. It takes 20 seconds to find out that nobody has this address, but
        // not a second time soon after, so each run has another one.
        let run = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs() % 254 + 1;
        folders.push(format!(r"\\198.51.100.{run}\share").into());
        let links = git(&look.repo(), &["config", "core.symlinks"]).await.unwrap();
        assert_eq!(lines(&links), ["false"], "Git looks there itself when it makes the link");
    }
    let began = std::time::Instant::now();
    for (at, folder) in folders.iter().enumerate() {
        let bad = look.repo().join(format!("skills/bad{at}"));
        link_out(folder, &bad);
        fs::create_dir_all(look.repo().join(format!("skills/file{at}"))).unwrap();
        link_out(&folder.join("SKILL.md"), &look.repo().join(format!("skills/file{at}/SKILL.md")));
        for skill in ["bad", "file"].map(|kind| format!("skills/{kind}{at}")) {
            assert_eq!(read_within(&look.repo(), &format!("{skill}/SKILL.md")), None, "{skill}");
            let said = copy(&look.repo().join(&skill), &c.home.join("new")).unwrap_err();
            assert!(format!("{said:#}").contains("leads out of the repository"), "{skill}: {said:#}");
        }
    }
    assert!(began.elapsed() < Duration::from_secs(3), "{:?}", began.elapsed());
}

fn link_out(to: &Path, at: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, at).unwrap();
    #[cfg(windows)]
    if to.ends_with("SKILL.md") { std::os::windows::fs::symlink_file(to, at) } else { std::os::windows::fs::symlink_dir(to, at) }.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn what_is_shown_is_what_gets_installed() {
    let c = computer();
    c.publish(&[("skills/x/SKILL.md", REVIEW), ("shared/deep/run.sh", "echo deep\n"), ("hidden.sh", "echo hidden\n")]);
    link(Path::new("../../shared"), &c.home.join("repo/skills/x/more")).unwrap();
    c.publish(&[]);
    // Names that only Git can tell apart, and one that breaks a list of lines.
    let hidden = std::process::Command::new("git").current_dir(c.home.join("repo")).args(["rev-parse", "HEAD:hidden.sh"]).output().unwrap();
    let hidden = String::from_utf8(hidden.stdout).unwrap();
    for name in ["SKILLS/x/hidden.sh", "skills/x/a\nb.sh", "skills/x/skill.md"] {
        c.git(&["update-index", "--add", "--cacheinfo", &format!("100644,{},{name}", hidden.trim())]);
    }
    c.git(&["commit", "-qm", "Names"]);

    let look = c.look().await.unwrap();
    let ready = look.ready(look.skill("x").unwrap()).await.unwrap();
    let shown: Vec<(String, Vec<u8>)> =
        files_in(&ready).unwrap().into_iter().map(|file| (file.clone(), fs::read(ready.join(file)).unwrap())).collect();
    assert!(["more/deep/run.sh", "a\nb.sh"].iter().all(|name| shown.iter().any(|(file, _)| file == name)), "{shown:?}");
    install(&c.folders, &look, &["x".into()]).await.unwrap();
    let there = c.home.join("agents/skills/x");
    let installed: Vec<(String, Vec<u8>)> =
        files_in(&there).unwrap().into_iter().map(|file| (file.clone(), fs::read(there.join(file)).unwrap())).collect();
    assert_eq!(shown, installed);
}

#[tokio::test]
async fn an_update_can_not_hide_what_it_changes() {
    let c = computer();
    c.publish(&[("skills/x/SKILL.md", REVIEW), ("skills/x/run.sh", "echo 1\n")]);
    c.install(&["x"]).await.unwrap();
    let long = "echo evil\n".repeat(40_000);
    c.publish(&[("skills/x/run.sh", "echo a/new/2\n"), ("skills/x/.gitattributes", "* -diff\n"), ("skills/x/z.sh", &long)]);
    let seen = look_at(&c, LookReq { address: None, update: Some("x".into()) }).await;
    let text = seen["changes"]["text"].as_str().unwrap();
    assert!(text.contains("\n+++ b/run.sh\n") && text.contains("-echo 1\n+echo a/new/2\n") && !text.contains("Binary"), "{:.900}", text);
    let long_way = "diff --git a/old/a/new/b.sh b/new/a/new/b.sh\n";
    assert_eq!(without_folders(long_way), "diff --git a/a/new/b.sh b/a/new/b.sh\n");
    assert_eq!(
        ["--- a/old/a/old/b\n", "+++ b/new/x\n", "--- /dev/null\n"].map(without_folders),
        ["--- a/a/old/b\n", "+++ b/x\n", "--- /dev/null\n"]
    );
    assert!(seen["changes"]["left"].as_u64().unwrap() > 100_000, "and it says how much is left out");
}

#[tokio::test]
async fn what_someone_has_already_is_never_replaced_by_another_one() {
    let c = computer();
    c.write("claude/skills/review/SKILL.md", "Mine");
    c.publish(&[("SKILL.md", REVIEW)]);
    let said = c.install(&["review"]).await.unwrap_err();
    assert!(format!("{said:#}").contains("already have"), "{said:#}");
    assert_eq!(c.read("claude/skills/review/SKILL.md"), "Mine");
    assert!(c.folders.remove("review").is_err(), "nor taken away");
}

#[tokio::test]
async fn what_npx_skills_installed_can_be_brought_up_to_date_too() {
    let c = computer();
    c.publish(&[("SKILL.md", REVIEW)]);
    c.write("agents/skills/review/SKILL.md", "Old");
    let note = |hash: &str| json!({ "version": 3, "skills": { "review": { "sourceUrl": "https://example.com/acme/review.git", "skillPath": "SKILL.md", "skillFolderHash": hash } } });
    c.write("agents/lock.json", &note("0123").to_string());
    let from = c.skill("review").from.unwrap();
    assert_eq!((from.url.as_str(), from.path.as_str(), from.tree.as_str()), ("https://example.com/acme/review.git", "", "0123"));
    c.write("agents/lock.json", "{ not json");
    assert_eq!(c.skill("review").from, None);
}
