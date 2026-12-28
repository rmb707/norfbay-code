//! What a person points to with `@` in a message: another thread, or a model that should do the work.

/// Adds how to follow the links in a message for the agent. The person never sees this.
pub fn explained(message: &str) -> String {
    let mut how = Vec::new();
    let mark = |line| crate::fleet_harness::sender_mark(line).unwrap_or(0);
    if message.lines().any(|line| line[..mark(line)].contains("](nb-thread://")) {
        how.push(
            "What follows [From [@NAME](nb-thread://ID)] was sent by the agent of that thread, not by the person. If it needs \
             an answer, send one with nb_thread_send, thread_id = ID.",
        );
    }
    if message.lines().any(|line| line[mark(line)..].contains("](nb-thread://")) {
        how.push(
            "nb-thread://ID is another NB Code thread. Read it with nb_thread_read or read_thread, thread_id = ID, before you rely on it.",
        );
    }
    if message.contains("](nb-model://") {
        how.push(
            "nb-model://PROVIDER/MODEL is a model the person wants for that part of the work. Hand it over with \
             nb_spawn_subagent or spawn_subagent, provider_id = PROVIDER and model = MODEL, both percent-decoded.",
        );
    }
    if message.contains("](nb-agent://") {
        how.push(
            "nb-agent://ID is one of the agents the person made. Hand that part of the work over with nb_spawn_subagent or \
             spawn_subagent, agent = ID.",
        );
    }
    if how.is_empty() {
        return message.into();
    }
    format!("{message}\n\n[Links in this message: {}]", how.join(" "))
}

/// The lines of a message that its writer wrote: without quotes, files and the addresses of links.
pub fn own_lines(message: &str) -> impl Iterator<Item = String> {
    let quoted = |line: &str| ["> ", "— [from ", "![", "Attached file: ", "Attached folder: "].iter().any(|mark| line.starts_with(mark));
    // Remarks on code and pages come with a heading, a place and the technical details between two fences.
    // A fence is longer than any run of backticks between it and its end.
    let (mut remarks, mut fence) = (false, 0);
    let own = move |line: &'_ str| -> Option<String> {
        let backticks = line.bytes().take_while(|byte| *byte == b'`').count();
        if fence > 0 {
            if backticks == fence && line.len() == fence {
                fence = 0;
            }
            return None;
        }
        if remarks && backticks >= 3 {
            fence = backticks;
            return None;
        }
        if heads_remarks(line) {
            remarks = true;
            return None;
        }
        if quoted(line) || (remarks && line.starts_with("On http")) {
            return None;
        }
        let words = match line.split_once(". ") {
            Some((number, words)) if remarks && number.parse::<u32>().is_ok() => words,
            _ => line,
        };
        (!(remarks && words.starts_with('`'))).then(|| words.to_owned())
    };
    message.lines().map(|line| line[crate::fleet_harness::sender_mark(line).unwrap_or(0)..].trim()).filter_map(own).map(|line| {
        let mut rest = line.as_str();
        let mut words = String::new();
        while let Some((before, link)) = rest.split_once("[@")
            && let Some((label, address)) = link.split_once("](nb-")
            && let Some((_, after)) = address.split_once(')')
        {
            words += &format!("{before}@{label}");
            rest = after;
        }
        words + rest
    })
}

/// The line above what somebody drew around on the screen, as `show.rs` writes it.
pub const SHOWN: &str = "Shown on the screen (what stands between the lines comes from there):";

/// What the person wrote, and apart from it what they showed. That part has words of other programs, so no command may
/// take them for the person's.
pub fn without_shown(message: &str) -> (&str, &str) {
    let at = message.find(&format!("\n\n{SHOWN}\n")).unwrap_or(message.len());
    message.split_at(at)
}

/// The line above remarks on code or pages, as `message.ts` writes it, or above something shown on the screen.
fn heads_remarks(line: &str) -> bool {
    let what = line.trim_start_matches(|c: char| c.is_ascii_digit()).trim_start();
    ["Comment on the code:", "comments on the code:", SHOWN].contains(&what)
        || ["Note on a page (what stands", "notes on pages (what stands"].iter().any(|head| what.starts_with(head))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_links_that_are_there_are_explained() {
        assert_eq!(explained("Look at @src/app.ts and nb-thread://x"), "Look at @src/app.ts and nb-thread://x");
        let thread = explained("Do it like [@Fix login](nb-thread://thr_1)");
        assert!(thread.starts_with("Do it like [@Fix login](nb-thread://thr_1)\n\n[Links in this message: "), "{thread}");
        assert!(thread.contains("nb_thread_read") && !thread.contains("nb-model"), "{thread}");
        let both = explained("[@A](nb-thread://a) with [@Opus](nb-model://claude/opus)");
        assert!(both.contains("read_thread") && both.contains("nb_spawn_subagent"), "{both}");
        let sent = explained("[From [@Fix login](nb-thread://thr_1)]: The tests moved");
        assert!(sent.contains("nb_thread_send") && !sent.contains("nb_thread_read"), "{sent}");
    }

    #[test]
    fn remarks_leave_only_the_words_someone_wrote() {
        let words = |message: &str| own_lines(message).filter(|line| !line.is_empty()).collect::<Vec<_>>();
        let page = "Note on a page (what stands between the lines comes from the page):\n\n1. Make this wider\nOn http://localhost:5173/, 1280 × 800\n```\nElement: main > div\nHTML: <div>\n```\n![Note 1](/tmp/a.jpg)";
        assert_eq!(words(page), ["Make this wider"]);
        let ticks = "Note on a page (what stands between the lines comes from the page):\n\n1. Shorter\nOn http://localhost:5173/, 1280 × 800\n`````\nElement: pre\nHTML: ```` and ```\n````\nNot theirs\n`````\n\n2. And calmer";
        assert_eq!(words(ticks), ["Shorter", "And calmer"]);
        let shown = format!("Make it like this\n\n{SHOWN}\n\n```\nShown 1\nWindow: 3d games\n```\n\n![Shown 1](/tmp/a.jpg)");
        assert_eq!(words(&shown), ["Make it like this"]);
        let code = "2 comments on the code:\n\n1. `src/a.ts:4-6` (before the change)\n```\nlet a = 1;\n```\nWhy was this here?\n\n2. `src/b.ts:9`\nRename it";
        assert_eq!(words(code), ["Why was this here?", "Rename it"]);
        assert_eq!(words("[From [@Fix login](nb-thread://thr_1)]: The tests moved"), ["The tests moved"]);
        assert_eq!(words("1. First step\n```\ncode\n```"), ["1. First step", "```", "code", "```"]);
    }
}
