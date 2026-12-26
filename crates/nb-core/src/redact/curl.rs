//! Finds the passwords in `curl -u name:password`.
//!
//! A command goes on over several lines and in quotes, and often stands in a string itself, as in JSON. So this reads it
//! as a shell does, from `curl` to where the command ends: `-u` means something else to most other programs.

use regex::Regex;
use std::collections::HashSet;
use std::ops::Range;
use std::sync::LazyLock;

/// A kind of quote, and how many backslashes stand before it.
type Quote = (char, usize);

/// A letter as the program gets it, and where it stands in the text.
struct Letter {
    letter: char,
    at: Range<usize>,
    /// In single quotes, where `$` is a letter like others.
    literal: bool,
}

/// What a value is made of that names a variable or says what to fill in.
const REFERENCE: &str = r"(?:\$env:[A-Za-z0-9_]+|\$\{(?:env:)?[A-Za-z0-9_]+(?::?\?[^{}]*)?\}|\$\(\)|\$(?:[A-Za-z0-9_]+|[@*?])|%[A-Za-z0-9_]+%|%[sv]|![A-Za-z0-9_]+!|\{\{[^{}]*(?:\}\})?|\{[A-Za-z0-9_]+\}|<[^<>]+>|\[SECRET\])";

/// How a single quote is written inside single quotes.
const INNER_QUOTE: &str = r#"'\\+''|'\\*"'\\*"'"#;

/// The quotes that are open at a place in a text, and whether each goes on after its line. Most that seem to are
/// apostrophes and inches.
#[derive(Default)]
struct Open {
    quotes: Vec<(Quote, bool)>,
    at: usize,
    line: usize,
    /// Where the last command ended. The same quotes are open there as before it.
    command_end: usize,
}

impl Open {
    fn read_to(&mut self, text: &str, to: usize) {
        static MARK: LazyLock<Regex> = LazyLock::new(|| super::regex(&format!(r#"\n|\\+n|{INNER_QUOTE}|\\*["'`]"#)));
        if (self.at..=to).contains(&self.command_end) {
            (self.at, self.line) = (self.command_end, self.command_end);
        }
        for mark in MARK.find_iter(&text[self.at..to]) {
            let (start, end) = (self.at + mark.start(), self.at + mark.end());
            let slashes = mark.as_str().bytes().take_while(|b| *b == b'\\').count();
            let letter = mark.as_str().chars().next_back().unwrap_or(' ');
            if matches!(letter, '\n' | 'n') {
                // A line end that is written out is in a string, which goes on.
                let string = (slashes > 0).then(|| ('"', (1 << slashes.trailing_zeros()) - 1));
                let string = self.quotes.iter().position(|(quote, _)| Some(*quote) == string).map_or(0, |at| at + 1);
                let mut nth = 0;
                self.quotes.retain(|(_, goes_on)| {
                    nth += 1;
                    nth <= string || *goes_on
                });
                self.line = end;
                continue;
            }
            let before = &text[self.line.min(start)..start];
            let after = text[end..].chars().next();
            let is_inner = mark.len() > slashes + 1;
            let in_word = is_in_word(before);
            let is_apostrophe = letter == '\'' && (slashes > 0 || in_word && after.is_some_and(char::is_alphanumeric));
            if is_apostrophe && !is_inner {
                continue;
            }
            let quote = if is_inner { ('\'', usize::from(self.has(('\'', 0)))) } else { (letter, slashes.min(15)) };
            let opens = before.chars().next_back().is_none_or(|before| before.is_whitespace() || "=:([{,$".contains(before))
                && after.is_some_and(|after| !" \t,;)]}".contains(after));
            let open = self.quotes.iter().position(|(open, _)| *open == quote);
            if let Some(at) = open {
                self.quotes.truncate(at);
            }
            // If one is open already, that was a stray one.
            if opens || open.is_none() && !in_word {
                self.quotes.push((quote, opens));
            }
        }
        self.at = to;
    }

    fn has(&self, quote: Quote) -> bool {
        self.quotes.iter().any(|(open, _)| *open == quote)
    }

    fn reader<'a>(&self, text: &'a str) -> Reader<'a> {
        let around: Vec<Quote> = self.quotes.iter().map(|(quote, _)| *quote).collect();
        let unit = around.iter().filter(|quote| quote.0 == '"').map(|quote| 2 * (quote.1 + 1)).max().unwrap_or(1);
        Reader { text, around, unit }
    }
}

/// Whether a quote after this stands in or after a word, as in `don't` and `3.5"`, and not after an option, as in `-u"name"`.
fn is_in_word(before: &str) -> bool {
    let word = before.trim_end_matches(char::is_alphanumeric);
    let is_option = word.strip_suffix('-').is_some_and(|rest| rest.is_empty() || rest.ends_with(char::is_whitespace));
    word.len() < before.len() && !is_option
}

/// The commands of a text that stand in the same quotes.
struct Reader<'a> {
    text: &'a str,
    /// The quotes that were opened before the command. It ends with them.
    around: Vec<Quote>,
    /// How many backslashes stand for one: twice as many in a string as outside.
    unit: usize,
}

impl Reader<'_> {
    /// The letter at a place, the backslashes that belong to it if it is a quote, and where the next one stands.
    fn read(&self, at: usize) -> Option<(Quote, usize)> {
        static INNER: LazyLock<Regex> = LazyLock::new(|| super::regex(&format!("^(?:{INNER_QUOTE})")));
        let rest = &self.text[at..];
        let slashes = rest.bytes().take(self.unit).take_while(|b| *b == b'\\').count();
        let after = at + slashes;
        let next = self.text[after..].chars().next();
        if slashes == self.unit || slashes > 0 && matches!(next, None | Some(' ' | '\r' | '\n')) {
            return Some((('\\', 0), after));
        }
        let letter = next?;
        let end = after + letter.len_utf8();
        if slashes > 0 && "nrtu".contains(letter) {
            // Only the last ones belong to it. In a string inside of JSON a line end has fewer than the quotes there.
            let own = 1 << slashes.trailing_zeros();
            if own < slashes {
                return Some((('\\', 0), after - own));
            }
            let hex = self.text.get(end..end + 4).and_then(|hex| u32::from_str_radix(hex, 16).ok());
            match (letter, hex.and_then(char::from_u32)) {
                ('n', _) => return Some((('\n', 0), end)),
                ('r', _) => return Some((('\r', 0), end)),
                ('t', _) => return Some((('\t', 0), end)),
                (_, Some(letter)) => return Some(((letter, if letter == '"' { self.unit - 1 } else { 0 }), end + 4)),
                _ => {}
            }
        }
        if letter == '\''
            && self.around.contains(&('\'', 0))
            && let Some(inner) = INNER.find(rest)
        {
            return Some((('\'', 1), at + inner.end()));
        }
        Some(((letter, if letter == '"' { slashes } else { 0 }), end))
    }

    /// Whether a quote ends the string that the command stands in. Before a word it opens one, even if a stray quote earlier
    /// in the text says otherwise.
    fn ends_with(&self, quote: Quote, after: usize) -> bool {
        let next = self.peek(after);
        self.around.contains(&quote) && next.is_none_or(|next| next.is_whitespace() || ",;:.)]}&|<>+\"'`\\".contains(next))
    }

    fn peek(&self, at: usize) -> Option<char> {
        self.read(at).map(|((letter, _), _)| letter)
    }

    /// Where the next line begins, if there is only a line end after the `\`, `^` or backtick before this place.
    fn next_line(&self, mut at: usize) -> Option<usize> {
        let mut has_blanks = false;
        loop {
            let ((letter, _), end) = self.read(at)?;
            match letter {
                ' ' | '\t' => has_blanks = true,
                '\r' => {}
                // With a blank before the line end the command is over, but an option on the next line was meant to belong to it.
                '\n' => return (!has_blanks || self.text[end..].trim_start_matches([' ', '\t']).starts_with('-')).then_some(end),
                _ => return None,
            }
            at = end;
        }
    }

    /// Where `(...)` ends. What runs in there is another command.
    fn substitution(&self, at: usize) -> Option<usize> {
        let mut depth = 0;
        for (length, b) in self.text[at..].bytes().take(1024).enumerate() {
            match b {
                b'(' => depth += 1,
                b')' => depth -= 1,
                _ => {}
            }
            // Deeper ones would be gone through again and again.
            if depth == 0 || depth > 8 {
                return (length > 0 && depth == 0).then_some(at + length + 1);
            }
        }
        None
    }

    /// Reads on to the end of a quote and returns the place after it, or nothing if it stays open.
    fn quoted(&self, mut at: usize, quote: Quote, escapes: bool, one_line: bool, letters: &mut Vec<Letter>) -> Option<usize> {
        let literal = quote.0 == '\'';
        loop {
            let (found, mut end) = self.read(at)?;
            if found == quote {
                return Some(end);
            }
            if self.ends_with(found, end) || one_line && found.0 == '\n' {
                return None;
            }
            let mut letter = found.0;
            if letter == '\\'
                && escapes
                && let Some((next, after)) = self.read(end).filter(|(next, _)| !self.around.contains(next))
            {
                (letter, end) = (next.0, after);
            } else if letter == '$'
                && quote.0 == '"'
                && let Some(after) = self.substitution(end)
            {
                push_substitution(letters, at..after);
                at = after;
                continue;
            }
            letters.push(Letter { letter, at: at..end, literal });
            at = end;
        }
    }

    /// The word at a place, where it ends, and whether the command ends there too.
    fn word(&self, mut at: usize) -> (Vec<Letter>, usize, bool) {
        let mut letters: Vec<Letter> = Vec::new();
        let mut depth = 0;
        while let Some((quote, end)) = self.read(at) {
            let letter = quote.0;
            let next = self.peek(end);
            let before = letters.last().map(|last| last.letter);
            match letter {
                '\'' | '"' | '`' => {
                    // Such as `-u"name:password"`.
                    let is_option = letters.len() < 8
                        && letters.first().is_some_and(|first| first.letter == '-')
                        && letters[1..].iter().all(|l| l.letter.is_ascii_alphabetic());
                    let is_start = is_option || before.is_none_or(|before| !before.is_alphanumeric())
                        // Right after another quote.
                        || letters.last().is_some_and(|last| last.at.end < at);
                    if self.ends_with(quote, end) {
                        return (letters, at, true);
                    }
                    if letter == '`'
                        && let Some(line) = self.next_line(end)
                    {
                        at = line;
                        continue;
                    }
                    let is_dollar = letter != '`' && letters.last().is_some_and(|last| last.letter == '$' && !last.literal);
                    if is_dollar {
                        letters.pop();
                    }
                    let count = letters.len();
                    let escapes = letter == '"' || is_dollar;
                    match self.quoted(end, quote, escapes, !is_start, &mut letters) {
                        Some(after) => {
                            if letter == '`' {
                                letters.truncate(count);
                                push_substitution(&mut letters, at..after);
                            }
                            at = after;
                        }
                        // The text is cut off here.
                        None if is_start || letter == '"' && letters[count..].last().is_some_and(|last| last.at.end == self.text.len()) => {
                            let line = letters[count..].iter().position(|l| l.letter == '\n');
                            letters.truncate(line.map_or(letters.len(), |line| count + line));
                            return (letters, self.text.len(), true);
                        }
                        // An apostrophe, or the end of a string that began on an earlier line.
                        None => {
                            letters.truncate(count);
                            if !next.is_some_and(char::is_alphanumeric) {
                                return (letters, at, true);
                            }
                            letters.push(Letter { letter, at: at..end, literal: false });
                            at = end;
                        }
                    }
                    continue;
                }
                '\\' | '^' if self.next_line(end).is_some() => {
                    at = self.next_line(end).unwrap_or(end);
                    continue;
                }
                '\\' => {
                    // A piece of JSON without the quotes around it.
                    let line = [r"\\\n", r"\\\r\n"].into_iter().find(|line| self.unit == 1 && self.text[at..].starts_with(line));
                    if let Some(line) = line {
                        at += line.len();
                        continue;
                    }
                    let escaped = self.read(end).filter(|(next, _)| !self.around.contains(next));
                    let (letter, end) = escaped.map_or((letter, end), |((next, _), after)| (next, after));
                    letters.push(Letter { letter, at: at..end, literal: true });
                    at = end;
                    continue;
                }
                // The logs of containers have a `|` before each line. In a shell no option comes right after it.
                '|' if letters.is_empty() && self.text[end..].trim_start_matches([' ', '\'', '"', '\\']).starts_with('-') => {
                    return (letters, end, false);
                }
                '\n' | ';' | '|' => return (letters, at, true),
                '&' if next.is_none_or(|next| next == '&' || next.is_whitespace()) || letters.is_empty() && next != Some('>') => {
                    return (letters, at, true);
                }
                ')' if depth == 0 => return (letters, at, true),
                '$' | '<' | '>' if let Some(after) = self.substitution(end) => {
                    push_substitution(&mut letters, at..after);
                    at = after;
                    continue;
                }
                '<' | '>' => {
                    let more = self.text[end..].bytes().take_while(|b| b"<>&".contains(b)).count();
                    return (letters, end + more, false);
                }
                letter if letter.is_whitespace() => return (letters, at, false),
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            letters.push(Letter { letter, at: at..end, literal: false });
            at = end;
        }
        (letters, self.text.len(), true)
    }
}

/// `$(...)` as a value is a reference, whatever runs in it.
fn push_substitution(letters: &mut Vec<Letter>, at: Range<usize>) {
    let end = at.end;
    letters.push(Letter { letter: '$', at, literal: false });
    letters.extend(['(', ')'].map(|letter| Letter { letter, at: end..end, literal: false }));
}

/// The letters of a `name:password` after its colon, piece by piece where quotes or line ends stand between them.
fn password(letters: &[Letter]) -> Vec<Range<usize>> {
    static NAME: LazyLock<Regex> = LazyLock::new(|| super::regex(&format!("^(?:{REFERENCE})")));
    static ONLY_REFERENCES: LazyLock<Regex> = LazyLock::new(|| super::regex(&format!("^(?:{REFERENCE})(?:{REFERENCE}|[-:@/._])*$")));

    let value: String = letters.iter().map(|letter| letter.letter).collect();
    let mut colon = 0;
    // There can be a colon in the name of a variable.
    while let Some(letter) = value[colon..].chars().next().filter(|letter| *letter != ':') {
        let name = if "$%!{<".contains(letter) { NAME.find(&value[colon..]) } else { None };
        colon += name.map_or(letter.len_utf8(), |name| name.end());
    }
    let Some(password) = value.get(colon + 1..).filter(|password| !password.is_empty()) else { return Vec::new() };
    let letters = &letters[value[..=colon].chars().count()..];
    let is_literal =
        letters[0].literal && password.starts_with('$') && !password[1..].starts_with(|c: char| "{(_".contains(c) || c.is_uppercase());
    if !is_literal && ONLY_REFERENCES.is_match(password) {
        return Vec::new();
    }
    letters.chunk_by(|a, b| a.at.end == b.at.start).map(|piece| piece[0].at.start..piece[piece.len() - 1].at.end).collect()
}

/// The passwords that a text gives to `curl`, in their order.
pub(super) fn passwords(text: &str) -> Vec<Range<usize>> {
    static CURL: LazyLock<Regex> = LazyLock::new(|| super::regex(r"(?i)curl(?:\.exe)?"));
    // `-u` and `-U`, also after short options without a value of their own. A diff has a `+` or `-` before them, and `grep`
    // the file and the line.
    static OPTION: LazyLock<Regex> = LazyLock::new(|| {
        super::regex(r"^(?:[^:]*:\d+:)?(?:\+?-[aBfgGiIjJklLMnNOpqRsSvVZ0-9#:]*[uU]|--[uU]$|[+-]?--(?:proxy-)?user(?:=|$))")
    });

    // Most texts that name `curl` have no such option anywhere, which is quickly seen.
    static HINT: LazyLock<Regex> = LazyLock::new(|| super::regex(r"-[a-zA-Z0-9#:]*[uU]"));

    let mut found = Vec::new();
    if !CURL.is_match(text) || !HINT.is_match(text) {
        return found;
    }
    let mut open = Open::default();
    // Where a word was read already, after an earlier `curl` of the same command.
    let mut seen = HashSet::new();
    let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
    for curl in CURL.find_iter(text) {
        let before = &text[..curl.start()];
        let is_line_end = before.ends_with(r"\n") || before.ends_with(r"\r") || before.ends_with(r"\t");
        if text[curl.end()..].starts_with(is_name) || before.ends_with(is_name) && !is_line_end {
            continue;
        }
        open.read_to(text, curl.start());
        let mut reader = open.reader(text);
        let mut at = curl.end();
        // Only the name of the program is in quotes.
        if let Some((quote, end)) = reader.read(at)
            && matches!(quote.0, '\'' | '"' | '`')
            && (reader.around.last() == Some(&quote) || before.ends_with(quote.0))
            && reader.peek(end) == Some(' ')
        {
            open.quotes.pop_if(|(open, _)| *open == quote);
            open.at = end;
            reader = open.reader(text);
            at = end;
        }
        let mut takes_value = false;
        loop {
            while let Some((_, end)) = reader.read(at).filter(|((letter, _), _)| letter.is_whitespace() && *letter != '\n') {
                at = end;
            }
            if !seen.insert((at, reader.unit, takes_value)) {
                break;
            }
            let (letters, end, is_last) = reader.word(at);
            if takes_value {
                found.extend(password(&letters));
            }
            if !letters.is_empty() {
                let start: String = letters.iter().take(200).map(|letter| letter.letter).collect();
                let option = OPTION.find(&start).map(|option| option.end());
                takes_value = option == Some(letters.len());
                if let Some(option) = option {
                    found.extend(password(&letters[option..]));
                }
            }
            if is_last {
                open.command_end = end;
                break;
            }
            at = end;
        }
    }
    found.sort_by_key(|part| (part.start, part.end));
    let mut end = 0;
    found.retain(|part| {
        part.start >= end && {
            end = part.end;
            true
        }
    });
    found
}

#[cfg(test)]
mod tests {
    use super::passwords;
    use crate::redact::{redact_json, redact_text};
    use serde_json::json;
    use std::time::{Duration, Instant};

    /// Each text with `PW` for the password, which has to go, and nothing else.
    fn assert_goes(text: &str) {
        for password in ["made-up7", "x", "Zürich!9"] {
            assert_eq!(redact_text(&text.replace("PW", password)), text.replace("PW", "[SECRET]"));
        }
    }

    const FORMS: &[&str] = &[
        "-u ann:PW",
        "-uann:PW",
        "--user ann:PW",
        "--user=ann:PW",
        "-U ann:PW",
        "-Uann:PW",
        "--proxy-user ann:PW",
        "--proxy-user=ann:PW",
        "-su ann:PW",
        "-sSLu ann:PW",
        "-sSLuann:PW",
        "-k4U ann:PW",
        "-u 'ann:PW'",
        "-u \"ann:PW\"",
        "-u $'ann:PW'",
        "-u'ann:PW'",
        "--user=\"ann:PW\"",
        "\"--user=ann:PW\"",
        "'-u' 'ann:PW'",
        "-u \"ann\":'PW'",
        "-u ann:\"PW\"",
        "-u ann:$'PW'",
        "-u 'CORP\\ann:PW'",
        "-u :PW",
        "-u $NAME:PW",
        "-u \"${NAME}:PW\"",
        "-u ann:PW -U bob:PW",
    ];

    #[test]
    fn the_password_goes_in_every_form_on_every_line() {
        for form in FORMS {
            for text in [
                "curl FORM https://example.com",
                "curl https://example.com FORM",
                "curl https://example.com \\\n  FORM",
                "curl https://example.com \\\n  FORM \\\n  -o out.txt\nsort -u a:bcdef",
                "curl \\\n\\\n  -s \\\n  -H 'Accept: a/b' \\\n  FORM",
                "curl https://example.com \\\r\n  FORM \\\r\n  -v\r\n",
                "curl https://example.com \\\nFORM\n",
                "curl.exe https://example.com `\n  FORM `\n  -v\n",
                "curl.exe https://example.com `\r\n  FORM\r\n",
                "curl https://example.com ^\r\n  FORM ^\r\n  -v\r\n",
                "+curl https://example.com \\\n+  FORM \\\n+  -v\n",
                "-curl https://example.com \\\n-  FORM\n",
                "web-1  | curl https://example.com \\\nweb-1  |   FORM\n",
                "/usr/bin/curl -s \\\n FORM",
                "C:\\Windows\\System32\\curl.exe -s FORM",
                "& \"C:\\Program Files\\curl.exe\" -s FORM",
                "sudo -u root curl -s \\\n FORM x",
                "env X=1 curl -s \\\n FORM x",
                "time curl -s \\\n FORM x | sort -u",
                "cd a && curl -s \\\n FORM && docker run -u 1000:1000 img",
                "x=$(curl -s \\\n FORM)",
                "x=\"$(cat a)\"; curl -s FORM; id",
                "curl -d '{\n  \"a\": \"it is\"\n}' FORM",
                "curl -w '%{http_code}\\n' FORM",
                "curl \"https://example.com/?a=1&b=2\" FORM",
                "curl https://example.com/?a=1&b=2 FORM",
                "curl x > out.txt 2>&1 FORM",
                "curl $(docker run -u 1000:1000 img) FORM",
                "curl `cat address` FORM",
                "don't wait: curl x FORM",
                "a 3.5\" disk: curl x \\\n FORM",
                "- a \"b\n- \"curl\" -s FORM",
                "> 'tis\ncurl -H \"it's\" FORM",
            ] {
                assert_goes(&text.replace("FORM", form));
            }
        }
    }

    #[test]
    fn the_option_and_its_value_can_stand_on_two_lines() {
        for text in [
            "curl x -u \\\n  ann:PW",
            "curl x --user \\\r\n  'ann:PW' -v",
            "curl x -su `\n  \"ann:PW\"",
            "curl x -u ^\r\n ann:PW",
            "curl x -u ann:\\\nPW -v",
            "curl x -u \\\n \\\n ann:PW",
            "a.sh:12:curl x \\\na.sh:13:-u ann:PW",
            "a.sh-12-curl x \\\na.sh-13-  -u ann:PW",
            "12:curl x \\\n13:  --user ann:PW",
            // A blank after the backslash is a slip.
            "curl x \\ \n  -u ann:PW",
        ] {
            assert_goes(text);
        }
    }

    #[test]
    fn a_password_in_several_pieces_goes_as_a_whole() {
        for (text, clean) in [
            ("curl -u 'ann':'pa'\"ss wo", "curl -u 'ann':'[SECRET]'\"[SECRET]"),
            ("curl -u ann:pa\"ss wo", "curl -u ann:[SECRET]\"[SECRET]"),
            ("curl -u ann:\"pa ss\" x", "curl -u ann:\"[SECRET]\" x"),
            ("curl -u 'ann:pa ss' x", "curl -u 'ann:[SECRET]' x"),
            ("curl -u ann:pa\\ ss x", "curl -u ann:[SECRET] x"),
            ("curl -u ann:pa'ss wo'rd x", "curl -u ann:[SECRET]'[SECRET]'[SECRET] x"),
            ("curl -u \"ann:pa\"'ss' x", "curl -u \"ann:[SECRET]\"'[SECRET]' x"),
            ("curl -u \"ann:pa\\\"ss\" x", "curl -u \"ann:[SECRET]\" x"),
            ("curl -u $'ann:pa\\'ss' x", "curl -u $'ann:[SECRET]' x"),
            ("curl -u ann:pa\\\nss x", "curl -u ann:[SECRET]\\\n[SECRET] x"),
            ("curl -u ann:pa:ss@x/y&z x", "curl -u ann:[SECRET] x"),
            ("curl -u 'ann:$ecret' x", "curl -u 'ann:[SECRET]' x"),
            ("curl -u \"ann:pa$X\" x", "curl -u \"ann:[SECRET]\" x"),
            ("curl -u \"ann:${P:-hunter}\" x", "curl -u \"ann:[SECRET]\" x"),
            ("curl -u ann:it's x", "curl -u ann:[SECRET] x"),
            // Cut off, as while a reply still comes in.
            ("curl x \\\n -u \"ann:pa ss", "curl x \\\n -u \"ann:[SECRET]"),
            ("curl x \\\n -u ann:p", "curl x \\\n -u ann:[SECRET]"),
        ] {
            assert_eq!(redact_text(text), clean);
            assert_eq!(redact_text(clean), clean, "a second time");
        }
    }

    #[test]
    fn a_command_inside_a_string_ends_with_it() {
        for text in [
            "ssh host \"curl -u ann:PW\" \"b\"",
            "ssh host 'curl x -u ann:PW' 'b'",
            "ssh host 'curl -u \"ann:PW\"' && docker run -u 1000:1000 'img'",
            "ssh host 'curl -u '\\''ann:PW'\\'' x' 'b'",
            "ssh host 'curl -u '\"'\"'ann:PW'\"'\"' x' 'b'",
            "bash -c \"curl \\\"x\\\" -u \\\"ann:PW\\\"\" \"b\"",
            "bash -c \"curl x \\\n -u 'ann:PW'\" \"b\"",
            "bash -c \"\n curl -u ann:PW\"\necho \"b\"",
            "bash -c \"\n cd a\n curl -u 'ann:PW'\" \"b\" && docker run -u 1000:1000 'img'",
            "ssh host '\n cd a\n curl -u ann:PW' 'b' && docker run -u 1000:1000 'img'",
            "bash -c \"cd a\n curl -u \\\"$USER:$PASS\\\" -U \\\"ann:PW\\\"\" \"b\"",
            "Run `curl -u ann:PW` or `docker run -u 1000:1000`.",
            "run(\"curl -u ann:PW\", \"sort -u a:bcdef\")",
        ] {
            assert_goes(text);
        }
    }

    #[test]
    fn the_password_goes_from_json_and_the_rest_reads_the_same() {
        for form in FORMS {
            for between in [" ", " \\\n  ", " \\\r\n ", " `\n ", " ^\r\n ", " \\\n"] {
                let command = format!("cd a\ncurl -w \"\\n\" x{between}{form}{between}-v\nsort -u a:bcdef 'c' \"d\"");
                let shown = |password: &str| json!({ "command": command.replace("PW", password), "b": "docker run -u 10:1000" });
                let (dirty, clean) = (shown("made-up7"), shown("[SECRET]"));
                assert_eq!(redact_json(&dirty), clean);
                assert_eq!(redact_text(&dirty.to_string()), clean.to_string());
                let (twice, clean_twice) = (json!([dirty.to_string(), "b"]), json!([clean.to_string(), "b"]));
                assert_eq!(redact_text(&twice.to_string()), clean_twice.to_string());
                // Arguments that are still coming in are no JSON yet.
                let dirty = dirty.to_string();
                for end in dirty.find("made-up7").unwrap()..dirty.len() {
                    if dirty.is_char_boundary(end) {
                        assert!(!redact_text(&dirty[..end]).contains("made"), "{}", &dirty[..end]);
                    }
                }
            }
        }
        // A piece of JSON without its quotes, and quotes as some programs write them.
        assert_goes("curl x \\\\\\n-u ann:PW");
        assert_goes("{\"command\":\"curl x \\\\\\n -u \\u0027ann:PW\\u0027 \\u0026\\u0026 docker run -u 10:1000\"}");
    }

    #[test]
    fn what_is_no_password_stays() {
        for text in [
            "sort -u a:bcdef",
            "git push -u origin main",
            "docker run -u 1000:1000 img",
            "sudo -u name id",
            "python -u a:bcdef",
            "rsync -u a:bcdef b:cdefg",
            "curl -u ann https://example.com:8080/a",
            "curl -u ann \\\n  https://example.com:8080/a",
            "curl -u ann: https://example.com",
            "curl x\nrsync -u a:bcdef",
            "curl x \\\n  -v\nrsync -u a:bcdef",
            "curl x \\\n\nrsync -u a:bcdef",
            "curl x \\\n  | rsync -u a:bcdef",
            "curl x \\ \nrsync -u a:bcdef",
            "curl x && docker run -u 1000:1000 img",
            "curl x&&docker run -u 1000:1000 img",
            "curl x; docker run -u 1000:1000 img",
            "curl x | docker run -u 1000:1000 img",
            "curl x & docker run -u 1000:1000 img",
            "curl x || docker run -u 1000:1000 img",
            "(curl x) || docker run -u 1000:1000 img",
            "docker run -u $(curl x) -u 1000:1000 img",
            "curl -u \"$USER:$PASS\" x",
            "curl -u $USER:$PASS x",
            "curl -u ${A}:${B} x",
            "curl x \\\n  -u '${A}:${B}'",
            "curl -u \"ann:$(cat \"my file\")\" x",
            "curl -u ann:`cat file` x",
            "curl.exe -u \"$env:NAME:$env:PASS\" x",
            "curl -u %NAME%:%PASS% x",
            "curl -u <user>:<password> x",
            "curl -u \"<user>:<your password>\" x",
            "curl -u {{ user }}:{{ pass }} x",
            "curl --url https://example.com:8080 --unix-socket=a:bcdef --upload-file a:bcdef",
            "curl -X PUT -Fu=a:bcdef -Hu:abcdef x",
            "curl_exec -u a:bcdef",
            "mycurl -u a:bcdef",
            "We use curl.\n\n- u: abcdef\n- user: a:bcdef\n",
            "tool: curl\nuser: ann:abcdef\nargs:\n  - -u\n  - a:bcdef\n",
            "-curl x\n+rsync -u a:bcdef\n",
            "curl can't do that.\nIt's rsync -u a:bcdef that can't.",
        ] {
            assert_eq!(redact_text(text), text);
        }
    }

    #[test]
    fn a_value_on_the_line_after_its_option_goes() {
        for text in [
            "wget x \\\n  --password=made-up77",
            "wget --password \\\n  made-up77 x",
            "wget --password \\\r\n  'made-up77' x",
            "deploy --token `\n  made-up77 x",
            "deploy --api-key ^\r\n  made-up77 x",
            "{\"command\":\"wget --password \\\\\\n  made-up77 x\"}",
            "curl x \\\n  -H \"Authorization: Bearer made-up77\"",
            "curl x \\\n  -H 'X-Api-Key: made-up77'",
        ] {
            assert!(!redact_text(text).contains("made-up77"), "{text}");
        }
        for text in ["deploy --token \\\n  --name server-2024", "ask for the token \\\n made-up77", "wget --password\nmade-up77"] {
            assert_eq!(redact_text(text), text);
        }
    }

    #[test]
    fn a_hostile_text_is_gone_through_once() {
        let parts = [
            "\\\n",
            "\\\r\n",
            "\\ ",
            "\\",
            "`\n",
            "^\r\n",
            "curl ",
            "curl \\\n",
            "curl '",
            "curl \"",
            "curl ' curl ' '",
            "curl $(",
            "$(",
            "curl \\\"",
            "curl -u ",
            "-u a:b ",
            "a'b\"",
            "curl a\"'`",
            "<",
            "{{",
            "\\\\\\n",
            "curl \\",
            "'\\''",
            "curl -u 'a:",
            ">",
            "%a",
            "curl\t \t",
            "curl `",
            "curl <",
            "curl (",
            "curl -u a:b\\\n",
            "a:$a",
        ];
        let once = |part: &str| {
            for start in ["curl ", "curl -u \"", "\"curl -u ", "'curl -u a:"] {
                let text = format!("{start}{}", part.repeat((1 << 18) / part.len()));
                let started = Instant::now();
                passwords(&text);
                // From every place anew it would take many minutes.
                assert!(started.elapsed() < Duration::from_secs(20), "{start}{part}: {:?}", started.elapsed());
            }
        };
        std::thread::scope(|all| {
            for some in parts.chunks(8) {
                all.spawn(move || some.iter().for_each(|part| once(part)));
            }
        });
    }
}
