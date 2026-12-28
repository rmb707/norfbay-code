//! Takes passwords, keys and tokens out of text before it is stored, logged, shared or shown to a model.
//!
//! Agents edit files from text that went through here, so ordinary code must come out unchanged:
//! `password: String` is a type, not a password.

use regex::{Captures, Regex};
use serde_json::Value;
use std::ops::Range;
use std::sync::LazyLock;

mod curl;

/// Tokens whose own form gives them away, by issuer.
const TOKENS: &[&str] = &[
    // AI providers: OpenAI, Anthropic, OpenRouter and others with `sk-`, then the rest by name.
    r"sk-[A-Za-z0-9_\-]{20,}",
    r"sk_[a-f0-9]{40,}",
    r"xai-[A-Za-z0-9]{40,}",
    r"gsk_[A-Za-z0-9]{40,}",
    r"csk-[a-z0-9]{40,}",
    r"pplx-[A-Za-z0-9]{40,}",
    r"nvapi-[A-Za-z0-9_\-]{40,}",
    r"tgp_v1_[A-Za-z0-9_\-]{30,}",
    r"tvly-[A-Za-z0-9\-]{20,}",
    r"r8_[A-Za-z0-9]{30,}",
    r"crsr_[A-Za-z0-9]{40,}",
    r"(?:hf|api_org)_[A-Za-z0-9]{30,}",
    // Google: API keys, sign-in tokens, client secrets.
    r"AIza[A-Za-z0-9_\-]{35}",
    r"AQ\.[A-Za-z0-9_\-]{30,}",
    r"ya29\.[A-Za-z0-9_\-.]{20,}",
    r"1//0[A-Za-z0-9_\-]{30,}",
    r"GOCSPX-[A-Za-z0-9_\-]{20,}",
    // AWS and other clouds.
    r"(?:AKIA|ASIA|ABIA|ACCA)[A-Z0-9]{16}",
    r"ABSK[A-Za-z0-9+/]{60,}=*",
    r"[A-Za-z0-9_~.]{3}\dQ~[A-Za-z0-9_~.\-]{31,34}",
    r"do[opr]_v1_[a-f0-9]{64}",
    r"dapi[a-f0-9]{32}",
    r"HRKU-[A-Za-z0-9_\-]{36,}",
    r"fm[12][ar]?_[A-Za-z0-9+/]{60,}=*",
    r"dp\.(?:pt|st|ct|sa)\.[A-Za-z0-9._\-]{40,}",
    r"hv[sbr]\.[A-Za-z0-9_\-]{24,}",
    r"pscale_(?:tkn|pw|oauth)_[A-Za-z0-9_=.\-]{32,}",
    r"sb[ps]_[a-f0-9]{40}",
    r"sb_secret_[A-Za-z0-9_\-]{20,}",
    r"pul-[a-f0-9]{40}",
    // Code hosts and package registries.
    r"gh[pousr]_[A-Za-z0-9_]{30,}",
    r"github_pat_[A-Za-z0-9_]{40,}",
    r"gl(?:pat|dt|rt|cbt|ptt|ft|imt|oas|soat|agent|ffct)-[A-Za-z0-9_.\-]{20,}",
    r"npm_[A-Za-z0-9]{36}",
    r"pypi-[A-Za-z0-9_\-]{50,}",
    r"rubygems_[a-f0-9]{48}",
    r"dckr_[po]at_[A-Za-z0-9_\-]{20,}",
    r"sgp_[A-Za-z0-9_]{40,}",
    // Services.
    r"xox[abeoprs](?:\.xox[bp])?-[A-Za-z0-9\-]{10,}",
    r"xapp-\d-[A-Za-z0-9\-]{20,}",
    r"[rs]k_(?:live|test|prod)_[A-Za-z0-9]{16,}",
    r"whsec_[A-Za-z0-9+/]{24,}=*",
    r"SG\.[A-Za-z0-9_\-]{16,}\.[A-Za-z0-9_\-]{16,}",
    r"SK[a-f0-9]{32}",
    r"xkeysib-[a-f0-9]{64}-[A-Za-z0-9]{16}",
    r"\d{8,10}:AA[A-Za-z0-9_\-]{33}",
    r"shp(?:at|ca|pa|ss)_[a-fA-F0-9]{32}",
    r"sq0[a-z]{3}-[A-Za-z0-9_\-]{22,}",
    r"ntn_[A-Za-z0-9]{40,}",
    r"lin_(?:api|oauth)_[A-Za-z0-9]{32,}",
    r"pat[A-Za-z0-9]{14}\.[a-f0-9]{64}",
    r"figd_[A-Za-z0-9_\-]{30,}",
    r"PMAK-[a-f0-9]{24}-[a-f0-9]{34}",
    r"gl(?:sa|c)_[A-Za-z0-9+/_]{32,}=*",
    r"sntry[su]_[A-Za-z0-9+/_=]{40,}",
    r"tskey-[A-Za-z0-9\-]{20,}",
    r"ops_eyJ[A-Za-z0-9+/]{100,}=*",
    r"A3-[A-Z0-9]{6}-[A-Z0-9\-]{20,}",
    r"AGE-SECRET-KEY-1[A-Z0-9]{58}",
];

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a valid pattern")
}

static TOKEN: LazyLock<Regex> = LazyLock::new(|| regex(&format!(r"\b(?:{})", TOKENS.join("|"))));

static PATTERNS: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    vec![
        (regex(r"\beyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}"), "[JWT]"),
        (regex(r#"(?i)\b(authorization["'\\]*\s*[:=]\s*["'\\]*(?:bearer|basic|token|apikey)\s+)[A-Za-z0-9._~+/=\-]{8,}"#), "${1}[TOKEN]"),
        // `scheme://user:password@host`. A `$` or `{` means the text only says where they come from.
        (regex(r"(?i)\b([a-z][a-z0-9+.\-]*)://[^\s:@/$<{]*:[^\s@/$<{]+@"), "${1}://[USER]:[SECRET]@"),
        (regex(r"(hooks\.slack\.com/(?:services|workflows|triggers)/)[A-Za-z0-9+/]{20,}"), "${1}[SECRET]"),
        (regex(r"(discord(?:app)?\.com/api/webhooks/\d+/)[A-Za-z0-9_\-]{20,}"), "${1}[SECRET]"),
        (regex(r"(?i)([?&](?:key|sig|signature|x-amz-signature|x-goog-signature|code)=)[A-Za-z0-9%._~+/=\-]{16,}"), "${1}[SECRET]"),
        (regex(r"(?i)([#?&]allow=)[0-9a-f]{16,}"), "${1}[SECRET]"),
        (regex(r"(?i)([?&]k=)[0-9a-f]{32}\b"), "${1}[SECRET]"),
        (regex(r"(?i)\b(nb-key\.)[0-9a-f]{16,}"), "${1}[SECRET]"),
    ]
});

/// `name = value`, `"name": "value"`, `--name value`, also inside escaped JSON and with the value on the next line of a command.
static PAIR: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r#"([A-Za-z0-9_\-]+)(["'\\]*(?:\s*(?::=|=>|[:=])\s*|[ ]+(?:\\+|`|\^)(?:\r|\n|\\+[rn])+[ \t]*|[ ]))(?:\\?"([^"\s\\]{4,})\\?"|'([^'\s\\]{4,})'|([^\s"'`,;\\&]{6,}))"#,
    )
});

/// `HTTP_API_KEY`, `x-api-key` and `apiKey` as lower-case words, without a number at the end.
fn words(name: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut previous = ' ';
    for c in name.chars() {
        if matches!(c, '_' | '-') || (previous.is_ascii_lowercase() && c.is_ascii_uppercase()) {
            words.push(String::new());
        }
        if c.is_ascii_alphanumeric() {
            words.last_mut().expect("never empty").push(c.to_ascii_lowercase());
        }
        previous = c;
    }
    words.retain(|word| !word.is_empty());
    while words.len() > 1 && words.last().is_some_and(|word| word.bytes().all(|b| b.is_ascii_digit())) {
        words.pop();
    }
    words
}

fn is_secret_name(name: &str) -> bool {
    let words = words(name);
    let Some((last, before)) = words.split_last() else { return false };
    let before = before.last().map(String::as_str);
    match last.as_str() {
        "password" | "passwd" | "passphrase" | "passcode" | "secret" | "apikey" | "jwt" => true,
        "pass" | "pwd" | "pat" => before.is_some(),
        "token" => !matches!(
            before,
            Some("page" | "next" | "continuation" | "cursor" | "sync" | "max" | "min" | "per" | "eos" | "bos" | "pad" | "stop")
        ),
        "key" if name.bytes().any(|b| b.is_ascii_lowercase()) => matches!(
            before,
            Some(
                "api"
                    | "access"
                    | "secret"
                    | "private"
                    | "encryption"
                    | "signing"
                    | "auth"
                    | "master"
                    | "account"
                    | "admin"
                    | "service"
                    | "role"
                    | "shared"
                    | "subscription"
                    | "license"
                    | "deploy"
                    | "nb"
            )
        ),
        // `OPENAI_KEY` and the like name their issuer.
        "key" => before.is_some_and(|word| {
            !matches!(word, "public" | "pub" | "primary" | "foreign" | "sort" | "partition" | "cache" | "hot" | "host")
        }),
        _ => false,
    }
}

/// Whether an environment variable holds a secret, going by its name.
pub fn is_secret_env_name(name: &str) -> bool {
    is_secret_name(&name.to_ascii_uppercase())
}

/// Text that says where a value comes from, or stands in for one.
fn is_reference(value: &str) -> bool {
    let first = value.chars().next().unwrap_or(' ');
    let folders = ["/Users/", "/home/", "/etc/", "/var/", "/opt/", "/usr/", "/tmp/", "/run/", "/private/", "/root/", "~/", "./"];
    matches!(first, '$' | '<' | '{' | '[' | '%' | '*' | '(')
        || value.contains("://")
        || value.contains("${")
        || value.chars().all(|c| c == first)
        || folders.iter().any(|folder| value.starts_with(folder))
}

fn has_digit(value: &str) -> bool {
    value.bytes().any(|b| b.is_ascii_digit())
}

fn is_secret_pair(name: &str, separator: &str, value: &str, quoted: bool) -> bool {
    if !is_secret_name(name) || is_reference(value) {
        return false;
    }
    // `NAME=value` in a shell, an .env file or the output of `env`.
    if separator == "=" && !name.bytes().any(|b| b.is_ascii_lowercase()) {
        return true;
    }
    if quoted {
        return value.chars().any(|c| !c.is_alphabetic() && !matches!(c, '_' | '-' | '.' | ':'));
    }
    if separator == " " && !name.starts_with("--") {
        return false;
    }
    let is_code = value.contains(['(', ')', '<', '>', '[', ']', '{', '}', '|']);
    // `token: arg1_value`, `secret=config.key2`
    let is_identifier = value.contains(['_', '.'])
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.'))
        && value.bytes().filter(u8::is_ascii_digit).count() < 4;
    value.len() >= 8 && has_digit(value) && !is_code && !is_identifier
}

fn redact_pairs(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let (mut copied, mut at) = (0, 0);
    while let Some(pair) = PAIR.captures_at(text, at) {
        let (name, separator) = (pair.get(1).expect("always there"), &pair[2]);
        let quoted = pair.get(3).or(pair.get(4));
        let value = quoted.or(pair.get(5)).expect("one of the three");
        let separator = if separator.starts_with(' ') && !separator.contains([':', '=']) { " " } else { separator };
        if is_secret_pair(name.as_str(), separator, value.as_str(), quoted.is_some()) {
            out.push_str(&text[copied..value.start()]);
            out.push_str("[SECRET]");
            copied = value.end();
            at = copied;
        } else {
            // The value may be the name of a pair itself, as in `env: TOKEN=...`.
            at = name.end();
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// What an agent has to know when it saves a text it was shown.
pub const PLACEHOLDER_NOTE: &str = "The new file contains [PRIVATE_KEY]. If that was copied from what you were shown, it only stands for a private key: the key itself is not in this file.";

/// The lines around a private key, in PEM, SSH2 and PuTTY files, and those around anything else in PEM, such as a certificate.
const MARK: &str = r"-{4,5} ?(?:BEGIN|END) [A-Z0-9 ]+-{4,5}|Private-Lines: \d+|Private-MAC: ";

#[derive(Clone, Copy, PartialEq)]
enum Mark {
    Begin,
    End,
    /// Of something that is no private key. No key goes on past it.
    Other,
}

/// How the first line of a private key reads, whatever stands before it: the kinds that `openssl` and `ssh-keygen` write.
static FIRST_ROW: LazyLock<Regex> = LazyLock::new(|| {
    let kinds = [
        r"MII~{3}IBA(?:AK[BC]|DA)",     // RSA, and RSA in PKCS#8
        r"MI[GH]~AgE(?:AM~|BB[DE])",    // EC with 384 and 521 bits, and EC in PKCS#8
        r"MH~CAQEE",                    // EC with 256 bits
        r"M[CE]~CAQAwBQYDK2V",          // Ed25519 and its kin
        r"MI~{4,6}BgkqhkiG9w0BBQ0",     // encrypted
        r"MI[GH]~M~{2}GCSqGSIb3DQEFDT", // encrypted, short
        r"b3BlbnNzaC1rZXktdjE",         // OpenSSH
    ];
    let kinds = kinds.join("|").replace('~', "[A-Za-z0-9+/]");
    regex(&format!(r"(?m)(?:^|[^A-Za-z0-9+/]|\\[nr]|%0[AaDd]|\x1b\[[0-9;]*m)\+?({kinds})"))
});

/// The base64 words of a part of a text. JSON may write `/` and `+` as `\/` and `\u002b`; a written-out line end or a colour
/// is not a part of a word.
fn base64_words(text: &str, part: Range<usize>) -> Vec<Range<usize>> {
    static WORD: LazyLock<Regex> = LazyLock::new(|| {
        regex(r"\x1b\[[0-9;]*[A-Za-z]|\\+[nrt]|%0[AaDd]|\\+u00(?:0[aAdD]|1[bB]\[[0-9;]*m)|((?:[A-Za-z0-9+/]|\\+(?:/|u002[bB]))+={0,3})")
    });
    let words = WORD.captures_iter(&text[part.clone()]).filter_map(|found| found.get(1));
    let words = words.filter(|word| word.as_str().bytes().any(|b| b.is_ascii_alphanumeric()));
    let words = words.map(|word| part.start + word.start()..part.start + word.end());
    words.filter(|word| !is_name_in_a_call(text, word)).collect()
}

/// `name(` or `(name)`, which is code. A key in a call stands in quotes or is longer.
fn is_name_in_a_call(text: &str, word: &Range<usize>) -> bool {
    let (before, after) = (&text[..word.start], &text[word.end..]);
    word.len() < 40
        && text[word.clone()].bytes().all(|b| b.is_ascii_alphanumeric())
        && (after.starts_with('(') || before.ends_with('(') && after.starts_with(')'))
}

/// Whether a word has what a line of random letters practically always has, and a long name or a path in code seldom.
fn looks_random(word: &str) -> bool {
    let has = |kind: fn(&u8) -> bool| word.as_bytes().iter().any(kind);
    has(u8::is_ascii_uppercase) && has(u8::is_ascii_lowercase) && has(u8::is_ascii_digit)
}

/// The punctuation before a line of a key. `grep`, `cat -n`, a diff or a log write the same before every line of one file.
fn punctuation(before: &str) -> String {
    static COLOUR: LazyLock<Regex> = LazyLock::new(|| regex(r"\x1b\[[0-9;]*[A-Za-z]"));
    let before = COLOUR.replace_all(before, "");
    before.chars().filter(|c| !c.is_alphanumeric() && !c.is_whitespace() && !":-+\"'`\\…".contains(*c)).collect()
}

/// A line of a text, or what is left of it before or after the mark of a key.
struct Line {
    text: Range<usize>,
    /// What ends it, if not a line end.
    mark: Option<Mark>,
}

fn lines_and_marks(text: &str) -> Vec<Line> {
    // A line end can also be written out, as in JSON or an address.
    static END: LazyLock<Regex> = LazyLock::new(|| regex(&format!(r"{MARK}|(?:\r|\n|\\+[nr]|%0[AaDd]|&#1[03];)+")));
    let mut lines = Vec::new();
    let mut from = 0;
    for end in END.find_iter(text) {
        let mark = match end.as_str() {
            line if !line.starts_with(['-', 'P']) => None,
            "Private-MAC: " => Some(Mark::End),
            line if line.starts_with('P') => Some(Mark::Begin),
            line if !line.contains("PRIVATE KEY") => Some(Mark::Other),
            line if line.contains("BEGIN") => Some(Mark::Begin),
            _ => Some(Mark::End),
        };
        lines.push(Line { text: from..end.start(), mark });
        from = end.end();
    }
    lines.push(Line { text: from..text.len(), mark: None });
    lines
}

/// What stands between a BEGIN and an END line, if that is a key and not code that names the two: every base64 word.
fn whole_key(text: &str, lines: &[Line]) -> Vec<Range<usize>> {
    let words: Vec<_> = lines.iter().map(|line| base64_words(text, line.text.clone())).collect();
    let letters: String = words.iter().flatten().map(|word| &text[word.clone()]).collect();
    let random: usize =
        words.iter().flatten().filter(|word| word.len() >= 12 && looks_random(&text[(*word).clone()])).map(|word| word.len()).sum();
    let all: usize = lines.iter().map(|line| text[line.text.clone()].bytes().filter(|b| !b.is_ascii_whitespace()).count()).sum();
    // Without the quotes and frames around each line.
    let bare =
        lines.iter().flat_map(|line| text[line.text.clone()].chars()).filter(|c| !c.is_whitespace() && !"\"'`,|│\\".contains(*c)).count();
    // Lines of a key are of one length, which the words of code and tables are not.
    let mut lengths: Vec<usize> = words.iter().flatten().map(|word| word.len()).collect();
    lengths.sort_unstable();
    let alike = lengths.chunk_by(|a, b| a == b).map(<[usize]>::len).max().unwrap_or(0);
    let share = |kind: fn(&u8) -> bool| letters.bytes().filter(kind).count() * 100 / letters.len().max(1);
    // A log can write a lot before each line.
    let shortest = if random >= 40 && random * 8 >= all {
        12
    // Very short lines read like words, unless there is nothing else and they are no language.
    } else if letters.len() >= 40
        && letters.len() * 10 >= bare * 8
        && alike * 10 >= lengths.len() * 7
        && share(u8::is_ascii_uppercase) >= 20
        && share(u8::is_ascii_lowercase) >= 20
        && share(u8::is_ascii_digit) >= 4
    {
        1
    } else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for (at, words) in words.iter().enumerate() {
        let before = rows.len();
        rows.extend(words.iter().filter(|word| word.len() >= shortest).cloned());
        // The last line of a key can be short. What stands before the END line is not a part of it.
        if !rows.is_empty() && (at + 1 < lines.len() || rows.len() > before) {
            rows.extend(words.last().cloned());
        }
    }
    rows
}

/// Follows a key line by line from one of its ends, whose lines have `mark` before them, to where it stops or to another mark.
/// Returns the line after that too.
fn follow(text: &str, lines: &[Line], mut at: usize, step: isize, mark: &str, mut rows: Vec<Range<usize>>) -> (Vec<Range<usize>>, usize) {
    let forward = step > 0;
    // Headers can stand before a key, and after it a short last line and a checksum.
    let mut others = if !rows.is_empty() {
        0
    } else if forward {
        12
    } else {
        2
    };
    let mut short = Vec::new();
    while let Some(line) = lines.get(at) {
        let words = base64_words(text, line.text.clone());
        let is_row = |word: &Range<usize>| match rows.last() {
            // All lines of a key but the last are of one length.
            Some(row) if word.len() == row.len() => true,
            // Code can name how several kinds of keys begin.
            Some(row) if forward && rows.len() == 1 && row.len() < 40 => false,
            None if forward && word.len() < 40 => false,
            _ => looks_random(&text[word.clone()]),
        };
        let found: Vec<_> = words.iter().filter(|word| word.len() >= 16 && is_row(word)).cloned().collect();
        let before = punctuation(&text[line.text.start..found.first().or(words.last()).map_or(line.text.end, |word| word.start)]);
        // The start of the first line may be missing.
        let is_cut = !forward && at == 0 && mark.ends_with(&before);
        // Right after the mark there can be headers, when the line ends of the key became blanks.
        let is_rest = forward && at > 0 && lines[at - 1].mark.is_some();
        if !found.is_empty() && (mark.starts_with(&before) || is_cut || is_rest) {
            if found[0].len() >= 40 {
                rows.append(&mut short);
            }
            rows.extend(found);
            others = 0;
        } else if let Some(last) = words.last() {
            if is_cut && !rows.is_empty() && punctuation(&text[last.end..line.text.end]).is_empty() {
                rows.push(last.clone());
            }
            if others == 0 {
                break;
            }
            others -= 1;
            if !forward {
                short.push(last.clone());
            }
        }
        let between = if forward { at } else { at.wrapping_sub(1) };
        if lines.get(between).is_none_or(|line| line.mark.is_some()) {
            at += 1;
            break;
        }
        at = at.wrapping_add_signed(step);
    }
    (rows, at)
}

/// The pieces of private keys in a text, in their order. A BEGIN or an END line is enough, or a first line that gives itself
/// away. Lines out of the middle read like those of a picture or a certificate.
fn key_rows(text: &str) -> Vec<Range<usize>> {
    // Looks for a word of each first line. All of `FIRST_ROW` takes ten times as long, and most text has no key.
    static HINT: LazyLock<Regex> = LazyLock::new(|| {
        regex(
            "PRIVATE KEY|Private-Lines|Private-MAC|IBAAK|IBADA|AgEAM|AgEBB|CAQEE|CAQAwBQYDK2V|BgkqhkiG9w0BBQ0|GCSqGSIb3DQEFDT|b3BlbnNzaC1rZXktdjE|\"kty",
        )
    });
    // The private numbers of a JSON web key.
    static WEB_KEY: LazyLock<Regex> = LazyLock::new(|| regex(r#""(?:d|p|q|dp|dq|qi|k)\\*"\s*:\s*\\*"([A-Za-z0-9_\-]{16,})"#));

    if !HINT.is_match(text) {
        return Vec::new();
    }
    let lines = lines_and_marks(text);
    let mut rows = Vec::new();
    // Each line is gone through once in each direction, whatever a file has in it.
    let mut done = 0;
    let marks: Vec<usize> = (0..lines.len()).filter(|at| lines[*at].mark.is_some()).collect();
    for (nth, &at) in marks.iter().enumerate() {
        let before = punctuation(&text[lines[at].text.clone()]);
        if lines[at].mark == Some(Mark::Begin) {
            let end = marks.get(nth + 1).filter(|end| lines[**end].mark == Some(Mark::End));
            let key = end.map(|end| whole_key(text, &lines[at + 1..=*end])).unwrap_or_default();
            if key.is_empty() {
                rows.extend(follow(text, &lines, at + 1, 1, &before, Vec::new()).0);
            } else {
                done = nth + 2;
                rows.extend(key);
            }
        } else if lines[at].mark == Some(Mark::End) && nth + 1 != done {
            // Only the mark stands on its line, or a key does as well.
            let alone =
                !base64_words(text, lines[at].text.clone()).iter().any(|word| word.len() >= 16 && looks_random(&text[word.clone()]));
            if !alone || at > 0 && lines[at - 1].mark.is_none() {
                rows.extend(follow(text, &lines, at - usize::from(alone), -1, &before, Vec::new()).0);
            }
        }
    }
    let mut from = 0;
    for first in FIRST_ROW.captures_iter(text).filter_map(|found| found.get(1)) {
        let at = lines.partition_point(|line| line.text.end <= first.start());
        if at < from || at >= lines.len() {
            continue;
        }
        let line = &lines[at];
        let own: Vec<_> = base64_words(text, first.start()..line.text.end).into_iter().filter(|word| word.len() >= 16).collect();
        let before = punctuation(&text[line.text.start..first.start()]);
        let count = own.len();
        let key = if line.mark.is_none() && count > 0 { follow(text, &lines, at + 1, 1, &before, own) } else { (own, at + 1) };
        from = key.1.max(at + 1);
        // Code can name how a key begins, which is not secret yet.
        if key.0.len() > count || key.0.first().is_some_and(|row| row.len() >= 24) {
            rows.extend(key.0);
        }
    }
    if text.contains("\"kty") {
        rows.extend(WEB_KEY.captures_iter(text).filter_map(|found| Some(found.get(1)?.range())));
    }
    rows.sort_by_key(|row| (row.start, row.end));
    let mut apart: Vec<Range<usize>> = Vec::new();
    for row in rows {
        match apart.last_mut() {
            Some(last) if row.start < last.end => last.end = last.end.max(row.end),
            _ => apart.push(row),
        }
    }
    apart
}

/// Whether every piece of a private key in a file is still in the text that is to replace it. An agent is shown
/// `[PRIVATE_KEY]` for them, and the owner may have no other copy.
pub fn keeps_private_keys(old: &str, new: &str) -> bool {
    let mut rest = new;
    key_rows(old).into_iter().all(|row| {
        let row = &old[row];
        rest.find(row).map(|at| rest = &rest[at + row.len()..]).is_some()
    })
}

/// Takes only private keys out. Every line stays where it is, so this also suits the text of a file that is going to be edited.
pub fn redact_private_keys(text: &str) -> String {
    replace(text, key_rows(text), "[PRIVATE_KEY]")
}

fn replace(text: &str, parts: Vec<Range<usize>>, placeholder: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for part in parts {
        out.push_str(&text[copied..part.start]);
        out.push_str(placeholder);
        copied = part.end;
    }
    out.push_str(&text[copied..]);
    out
}

/// Takes private keys, tokens, passwords and sign-in details out of a text.
pub fn redact_text(input: &str) -> String {
    let mut out = replace(input, curl::passwords(input), "[SECRET]");
    for (pattern, replacement) in PATTERNS.iter() {
        out = pattern.replace_all(&out, *replacement).into_owned();
    }
    out = redact_private_keys(&out);
    out = TOKEN
        .replace_all(&out, |found: &Captures| {
            let token = &found[0];
            // `sk-loading-spinner-container` is a class name.
            let is_word = token.starts_with("sk-") && !token.bytes().any(|b| b.is_ascii_digit() || b.is_ascii_uppercase());
            if is_word { token.to_string() } else { "[TOKEN]".to_string() }
        })
        .into_owned();
    redact_pairs(&out)
}

/// Does the same for every text inside a JSON value, and blanks what is stored under a secret's name.
pub fn redact_json(val: &Value) -> Value {
    match val {
        Value::String(s) => Value::String(redact_text(s)),
        Value::Array(arr) => Value::Array(arr.iter().map(redact_json).collect()),
        Value::Object(map) => map
            .iter()
            .map(|(key, value)| {
                let is_secret =
                    is_secret_name(key) || ["authorization", "cookie", "set-cookie"].iter().any(|name| key.eq_ignore_ascii_case(name));
                let clean = match value {
                    Value::String(s) if is_secret && !s.is_empty() && !is_reference(s) => Value::String("[SECRET]".into()),
                    other => redact_json(other),
                };
                (key.clone(), clean)
            })
            .collect::<serde_json::Map<_, _>>()
            .into(),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Random-looking text. The samples are put together here so that no scanner takes them for real keys.
    fn body(alphabet: &str, length: usize) -> String {
        let letters: Vec<char> = alphabet.chars().collect();
        let mut state = 7_u64;
        (0..length)
            .map(|_| {
                state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                letters[(state >> 33) as usize % letters.len()]
            })
            .collect()
    }

    const HEX: &str = "0123456789abcdef";
    const UPPER: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    const ALNUM: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    const URL: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_-";

    #[test]
    fn knows_the_keys_of_common_services() {
        let shapes: &[(&str, &str, usize)] = &[
            ("sk-ant-api03-", URL, 95),
            ("sk-ant-oat01-", URL, 95),
            ("sk-proj-", URL, 156),
            ("sk-svcacct-", URL, 156),
            ("sk-or-v1-", HEX, 64),
            ("sk-", HEX, 32),
            ("sk_", HEX, 48),
            ("xai-", ALNUM, 80),
            ("gsk_", ALNUM, 52),
            ("pplx-", ALNUM, 48),
            ("nvapi-", URL, 64),
            ("tvly-dev-", ALNUM, 32),
            ("r8_", ALNUM, 37),
            ("crsr_", HEX, 64),
            ("hf_", ALNUM, 34),
            ("AIza", URL, 35),
            ("AQ.Ab8", URL, 47),
            ("ya29.a0", URL, 160),
            ("1//0g", URL, 98),
            ("GOCSPX-", URL, 28),
            ("AKIA", UPPER, 16),
            ("ASIA", UPPER, 16),
            ("ABSK", ALNUM, 128),
            ("dop_v1_", HEX, 64),
            ("dapi", HEX, 32),
            ("hvs.", URL, 95),
            ("sbp_", HEX, 40),
            ("sb_secret_", URL, 31),
            ("ghp_", ALNUM, 36),
            ("ghs_", ALNUM, 36),
            ("github_pat_", ALNUM, 82),
            ("glpat-", URL, 20),
            ("gldt-", URL, 20),
            ("glrt-", URL, 20),
            ("npm_", ALNUM, 36),
            ("pypi-AgEIcHlwaS5vcmc", URL, 120),
            ("dckr_pat_", URL, 27),
            ("xoxb-1234567890-1234567890123-", ALNUM, 24),
            ("xoxe.xoxp-1-", UPPER, 163),
            ("xapp-1-A0123456789-1234567890123-", HEX, 64),
            ("sk_live_", ALNUM, 24),
            ("sk_test_", ALNUM, 99),
            ("rk_test_", ALNUM, 99),
            ("whsec_", ALNUM, 32),
            ("SK", HEX, 32),
            ("shpat_", HEX, 32),
            ("ntn_", ALNUM, 46),
            ("lin_api_", ALNUM, 40),
            ("figd_", URL, 40),
            ("glsa_", ALNUM, 41),
            ("tskey-auth-", ALNUM, 40),
            ("AGE-SECRET-KEY-1", UPPER, 58),
            ("123456789:AA", URL, 33),
        ];
        let mut samples: Vec<String> = shapes.iter().map(|(start, alphabet, n)| format!("{start}{}", body(alphabet, *n))).collect();
        samples.push(format!("SG.{}.{}", body(URL, 22), body(URL, 43)));
        samples.push(format!("PMAK-{}-{}", body(HEX, 24), body(HEX, 34)));
        samples.push(format!("eyJ{}.eyJ{}.{}", body(URL, 33), body(URL, 90), body(URL, 43)));
        for sample in &samples {
            for text in
                [sample.clone(), format!("see \"{sample}\", ok"), format!("https://x.example/?q={sample}"), format!("KEY={sample}\nnext")]
            {
                let clean = redact_text(&text);
                assert!(!clean.contains(&sample[sample.len() - 14..]), "{clean}");
                assert!(clean.contains("[TOKEN]") || clean.contains("[JWT]") || clean.contains("[SECRET]"), "{clean}");
            }
        }
    }

    #[test]
    fn takes_secrets_out_of_headers_addresses_and_settings() {
        let key = body(ALNUM, 40);
        for text in [
            format!("Authorization: Bearer {key}"),
            format!("{{\"Authorization\":\"Bearer {key}\"}}"),
            format!("-H 'x-api-key: {key}'"),
            format!("AWS_SECRET_ACCESS_KEY={key}"),
            format!("export CLOUDFLARE_API_TOKEN=\"{key}\""),
            format!("env: SECRET_KEY={key}"),
            format!("OPENAI_KEY={key}"),
            format!("DB_PASS_2={key}"),
            format!("postgres://app:{key}@db.internal:5432/app"),
            format!("redis://:{key}@cache:6379"),
            format!("https://x-access-token:{key}@github.com/a/b.git"),
            format!("curl -u admin:{key} https://x.example"),
            format!("https://hooks.slack.com/services/T0000/B0000/{key}"),
            format!("https://maps.example/api?key={key}&v=3"),
            format!("deploy --token {key} --force"),
            format!("deploy --api-key={key}"),
            format!("client_secret: {key}"),
            format!("{{\\\"refreshToken\\\":\\\"{key}\\\"}}"),
            format!("const apiKey = '{key}';"),
            format!("-H 'X-NB-Key: {}'", body(HEX, 64)),
            format!("Sec-WebSocket-Protocol: nb-code, nb-key.{}", body(HEX, 64)),
            format!("http://127.0.0.1:7337/#allow={}", body(HEX, 32)),
            format!("https://mac.ts.net:7337/?settings=phone#allow={}", body(HEX, 32)),
            format!("/api/fs/raw?path=a.png&k={}", body(HEX, 32)),
        ] {
            let clean = redact_text(&text);
            assert!(!clean.contains(&key[20..]), "{clean}");
            assert!(!clean.contains(&body(HEX, 32)[16..]), "{clean}");
        }
        assert_eq!(redact_text("PASSWORD=hunter\nPWD=/srv/app"), "PASSWORD=[SECRET]\nPWD=/srv/app");
        assert_eq!(redact_text("\"password\": \"hunter2!\", \"user\": \"ann\""), "\"password\": \"[SECRET]\", \"user\": \"ann\"");
        assert_eq!(redact_text("postgres://ann:pw@db/app"), "postgres://[USER]:[SECRET]@db/app");
        for label in ["RSA PRIVATE KEY", "OPENSSH PRIVATE KEY", "PGP PRIVATE KEY BLOCK"] {
            let block = format!("-----BEGIN {label}-----\n{key}{key}\n{key}\n-----END {label}-----");
            let clean = redact_text(&format!("a {block} b"));
            assert!(clean.starts_with("a ") && clean.ends_with(" b") && !clean.contains(&key[..12]), "{clean}");
            let cut_off = &block[..block.len() - 30];
            assert!(!redact_text(cut_off).contains(&key), "{label}");
        }
    }

    #[test]
    fn leaves_ordinary_code_and_text_alone() {
        for text in [
            "struct Login { password: String, token: Option<String>, api_key: &'a str }",
            "password: string | undefined;",
            "const token = await getToken(user2);",
            "let secret = config.secret_v2;",
            "API_KEY=$OPENAI_API_KEY ./run",
            "api_key = os.environ[\"OPENAI_API_KEY\"]",
            "token: ${{ secrets.GITHUB_TOKEN }}",
            "https://${USER}:${TOKEN}@github.com/a/b.git",
            "\"password\": \"Passwort\", \"forgotPassword\": \"Vergessen\"",
            "PASSWORD=********",
            "MAX_TOKENS=4096 nextPageToken: \"CAUQAA12345\"",
            "PRIMARY_KEY=id cacheKey: \"thread-12\" key: \"row_123456\"",
            "class=\"sk-loading-spinner-container-large\"",
            "PWD=/home/ann/project2",
            "SSH_KEY=~/.ssh/id_ed25519",
            "https://example.com:8080/a@b",
            "the token budget is 200000 and the password field stays empty",
            "commit 3f786850e387550fdab836ed7e6dc881de23001b",
        ] {
            assert_eq!(redact_text(text), text);
        }
    }

    #[test]
    fn json_is_redacted_by_name_and_by_content() {
        let key = body(ALNUM, 40);
        let clean = redact_json(&json!({
            "headers": { "Authorization": format!("Bearer {key}"), "cookie": "sid=abc" },
            "password": "correct horse battery",
            "steps": [{ "command": format!("GITHUB_TOKEN={key} git push") }],
            "nextPageToken": "CAUQAA",
            "tokens": 12,
            "token": "",
        }));
        assert_eq!(
            clean,
            json!({
                "headers": { "Authorization": "[SECRET]", "cookie": "[SECRET]" },
                "password": "[SECRET]",
                "steps": [{ "command": "GITHUB_TOKEN=[SECRET] git push" }],
                "nextPageToken": "CAUQAA",
                "tokens": 12,
                "token": "",
            })
        );
    }

    /// Made-up keys as programs write them. The first is long, and `None` stands for a kind whose first line says nothing.
    fn keys() -> Vec<(&'static str, Option<&'static str>, String)> {
        let rows = |start: &str, width: usize, count: usize| {
            let letters = format!("{start}{}", body(ALNUM, width * count + 20 - start.len()));
            letters.as_bytes().chunks(width).map(|row| String::from_utf8(row.to_vec()).unwrap()).collect::<Vec<_>>().join("\n")
        };
        [
            ("RSA PRIVATE KEY", "MIIJKQIBAAKCAgEA", 64, ""),
            ("PRIVATE KEY", "MIIEvQIBADANBgkqhkiG9w0BAQEFAASC", 64, ""),
            ("EC PRIVATE KEY", "MIHcAgEBBEIB", 64, ""),
            ("OPENSSH PRIVATE KEY", "b3BlbnNzaC1rZXktdjEA", 70, ""),
            ("ENCRYPTED PRIVATE KEY", "MIIFHDBOBgkqhkiG9w0BBQ0w", 64, ""),
            ("RSA PRIVATE KEY", "", 64, "Proc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,0123456789ABCDEF\n\n"),
            ("PGP PRIVATE KEY BLOCK", "", 64, "Version: GnuPG v2\n\n"),
        ]
        .into_iter()
        .map(|(label, start, width, headers)| {
            let sum = if label.starts_with("PGP") { "\n=aB3d" } else { "" };
            let block = format!("-----BEGIN {label}-----\n{headers}{}{sum}\n-----END {label}-----", rows(start, width, 50));
            (label, (!start.is_empty()).then_some(start), block)
        })
        .collect()
    }

    /// The ways a line of a file is shown.
    fn shown_as(way: usize, number: usize, line: &str) -> String {
        match way {
            0 => line.into(),
            1 => format!("conf/key-2.pem:{number}:{line}"),
            2 => format!("conf/key-2.pem-{number}-{line}"),
            3 => format!("{number}:{line}"),
            4 => format!("{number:>6}\t{line}"),
            5 => format!("{number:>5}:{}| {line}", body(HEX, 4)),
            6 => format!("+{line}"),
            7 => format!("-{line}"),
            8 => format!("    {line}"),
            9 => format!("web-1  | 2026-01-02T03:04:{:02}.120Z {line}", number % 60),
            10 => format!("conf/key-2.pem{0}{number}{0}{line}", if number == 7 { ':' } else { '-' }),
            _ => format!("> {line}"),
        }
    }

    #[test]
    fn a_part_of_a_private_key_is_taken_out_however_it_is_shown() {
        for (label, first_row, block) in keys() {
            let lines: Vec<&str> = block.lines().collect();
            let is_key = |line: &&&str| line.len() >= 16 && !line.starts_with('-') && !line.contains(':');
            for way in 0..12 {
                for ending in ["\n", "\r\n", "\\n"] {
                    let show = |from: usize, to: usize| {
                        let shown: Vec<String> = (from..to).map(|at| shown_as(way, at + 1, lines[at])).collect();
                        format!("one.{ending}{}{ending}", shown.join(ending))
                    };
                    let mut parts = vec![(0, lines.len()), (0, 40), (10, lines.len()), (lines.len() - 3, lines.len())];
                    // Without a BEGIN and an END line, only some kinds say what they are.
                    if first_row.is_some() {
                        parts.push((1, 40));
                    }
                    for (from, to) in parts {
                        let clean = redact_text(&show(from, to));
                        for line in lines[from..to].iter().filter(is_key) {
                            assert!(!clean.contains(&line[..12]), "{label}, way {way}, {from}..{to}, {ending:?}: {clean}");
                        }
                        assert!(clean.starts_with("one.") && clean.contains("[PRIVATE_KEY]"), "{clean}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_key_in_a_file_goes_and_every_line_stays() {
        for (label, _, block) in keys() {
            for text in [
                format!("a: 1\nkey: |\n  {}\nb: 2\n", block.replace('\n', "\n  ")),
                format!("k = \"{}\"\nb: 2\n", block.replace('\n', "\\n")),
                format!("k = \"{}\"\nb: 2\n", block.replace('\n', " ")),
            ] {
                let clean = redact_private_keys(&text);
                assert_eq!(clean.lines().count(), text.lines().count(), "{label}");
                assert!(clean.ends_with("\nb: 2\n") && clean.contains(&format!("-----BEGIN {label}-----")), "{clean}");
                for line in block.lines().filter(|line| line.len() >= 16 && !line.starts_with('-') && !line.contains(':')) {
                    assert!(!clean.contains(&line[..12]), "{label}: {clean}");
                }
            }
        }
    }

    /// The ways a key stands in code, tables, logs and settings.
    fn written_as(block: &str) -> Vec<(&'static str, String)> {
        let each = |show: &dyn Fn(usize, &str) -> String, between: &str| {
            block.lines().enumerate().map(|(at, line)| show(at, line)).collect::<Vec<_>>().join(between)
        };
        let json = json!({ "private_key": block, "port": 1 }).to_string();
        vec![
            ("joined with +", format!("const k = {};", each(&|_, line| format!("\"{line}\\n\""), " +\n  "))),
            ("joined with + and no line ends", format!("const k = {};", each(&|_, line| format!("\"{line}\""), " +\n  "))),
            ("joined with .", format!("$k = {};", each(&|_, line| format!("'{line}'"), " .\n  "))),
            ("a line end and a backslash", format!("const k = \"{}\";", each(&|_, line| line.into(), "\\n\\\n"))),
            ("a backslash", format!("k = \"{}\"", each(&|_, line| line.into(), "\\\n"))),
            ("JSON", json.clone()),
            ("JSON with \\/", json.replace('/', "\\/")),
            ("JSON with \\u002b", json.replace('+', "\\u002B")),
            ("JSON in JSON", json!(json).to_string()),
            ("a JSON list", serde_json::to_string_pretty(&block.lines().collect::<Vec<_>>()).unwrap()),
            ("a table", each(&|_, line| format!("| {line} |"), "\n")),
            ("a box", each(&|_, line| format!("│ {line:<70} │"), "\n")),
            ("colours", each(&|_, line| format!("\x1b[32m{line}\x1b[0m"), "\n")),
            ("a diff in colours", each(&|_, line| format!("\x1b[32m+\x1b[m\x1b[32m{line}\x1b[m"), "\n")),
            (
                "grep in colours",
                each(&|at, line| format!("\x1b[35mk.pem\x1b[m\x1b[36m:\x1b[m\x1b[32m{at}\x1b[m\x1b[36m:\x1b[m{line}"), "\n"),
            ),
            ("a log", each(&|at, line| format!("2026-01-02T03:04:05Z {} web: {line}", ["INFO", "WARN"][at % 2]), "\n")),
            ("blame", each(&|at, line| format!("a1b2c3d4 ({} 2026-01-02 03:04:05 +0100 {at:>3}) {line}", ["Ann", "Rob"][at % 2]), "\n")),
            ("an address", format!("k={}", block.replace('\n', "%0A"))),
            ("XML", format!("<k>{}</k>", block.replace('\n', "&#10;"))),
            ("old line ends", block.replace('\n', "\r")),
            ("wide spaces", each(&|_, line| format!("\u{a0}\u{2003}{line}\u{200b}"), "\n")),
        ]
    }

    #[test]
    fn a_key_goes_whatever_stands_around_its_lines() {
        for (label, _, block) in keys() {
            // Real keys have these two as well.
            let block = block.replace("Q9", "/+");
            let rows: Vec<&str> = block.lines().filter(|line| line.len() >= 16 && !line.starts_with('-') && !line.contains(':')).collect();
            for (way, text) in written_as(&block) {
                let parts: Vec<&str> = text.split_inclusive('\n').collect();
                // All of it, its beginning and its end, as `head` and `tail` show them.
                let cuts = [text.clone(), parts[..parts.len() * 2 / 3].concat(), parts[parts.len() / 3..].concat()];
                for (cut, text) in cuts.iter().enumerate() {
                    for clean in [redact_private_keys(text), redact_text(text)] {
                        let clean = clean.replace("\\/", "/").replace("\\u002B", "+");
                        assert!(rows.iter().all(|row| !clean.contains(&row[..12])), "{label}, {way}, cut {cut}: {clean}");
                    }
                }
                assert_eq!(redact_private_keys(&text).lines().count(), text.lines().count(), "{label}, {way}");
            }
        }
    }

    #[test]
    fn keys_in_other_forms_go() {
        let (row, end) = (body(ALNUM, 64), body(ALNUM, 43));
        let web = json!({ "kty": "EC", "crv": "P-256", "x": row, "d": format!("{}-_{}", &end[..20], &end[20..]) });
        for text in [
            // On one line without BEGIN, as in a file of variables.
            format!("APP_KEY=MIIEpAIBAAKC{row}{row}\nPORT=1\n"),
            format!("Private-Lines: 2\n{row}\n{end}=\nPrivate-MAC: {}\n", body(HEX, 64)),
            format!("---- BEGIN SSH2 ENCRYPTED PRIVATE KEY ----\nComment: \"a\"\n{row}\n{end}\n---- END SSH2 ENCRYPTED PRIVATE KEY ----\n"),
            web.to_string().replace(&row, "x"),
            json!(web.to_string().replace(&row, "x")).to_string(),
        ] {
            for clean in [redact_private_keys(&text), redact_text(&text)] {
                assert!(!clean.contains(&row[..12]) && !clean.contains(&end[..12]) && !clean.contains(&end[30..]), "{clean}");
            }
        }
        // The public half of a web key stays.
        assert!(redact_private_keys(&web.to_string()).contains(&row));
    }

    /// Something in PEM that is no private key.
    fn no_key(label: &str) -> String {
        let letters = format!("MIIDazCCAlOgAwIBAgIU{}", body(ALNUM, 64 * 12).chars().rev().collect::<String>());
        let rows: Vec<&str> = letters.as_bytes().chunks(64).map(|row| std::str::from_utf8(row).unwrap()).collect();
        format!("-----BEGIN {label}-----\n{}\n-----END {label}-----", rows.join("\n"))
    }

    #[test]
    fn what_is_not_a_key_stays_next_to_one_and_next_to_its_name() {
        let (begin, end) = ("-----BEGIN PRIVATE KEY-----", "-----END PRIVATE KEY-----");
        let (cert, public) = (no_key("CERTIFICATE"), no_key("PUBLIC KEY"));
        let indented = cert.replace('\n', "\n  ");
        for text in [
            format!("const HEADER: &str = \"{begin}\";\nconst CERT: &str = \"{cert}\";\n"),
            format!("if pem.contains(\"{begin}\") {{\n    return Err(Private);\n}}\nlet cert = \"{cert}\";\n"),
            format!("HEADER = \"{begin}\"\nCERT = b\"\"\"{cert}\"\"\"\n"),
            format!("header: \"{begin}\"\nca: |\n  {indented}\n"),
            format!("It starts with `{begin}`.\n\nThe certificate:\n\n```\n{cert}\n```\n"),
            format!("const PUBLIC = `{public}`;\nconst END = '{end}';\n"),
            format!("{public}\n{end}\n"),
            format!("{begin}\n{public}\n"),
            format!("BEGIN = '{begin}'\nCERT = '{cert}'\nEND = '{end}'\n"),
            format!("KINDS = ['MIIEpAIBAAKC']\n{cert}\n"),
        ] {
            assert_eq!(redact_private_keys(&text), text);
            assert_eq!(redact_text(&text), text);
            assert!(keeps_private_keys(&text, ""), "{text}");
        }
        for (label, _, block) in keys() {
            for (text, changed) in [
                (format!("{block}\n{cert}\n"), format!("{block}\n{public}\n")),
                (format!("{cert}\n{block}\n"), format!("{block}\n")),
                (format!("{cert}\n{block}\n{public}"), block.clone()),
            ] {
                let clean = redact_private_keys(&text);
                assert!(text.contains(&cert) && clean.contains(&cert), "{label}: {clean}");
                for row in block.lines().filter(|line| line.len() >= 16 && !line.starts_with('-') && !line.contains(':')) {
                    assert!(!clean.contains(&row[..12]), "{label}: {clean}");
                }
                assert!(keeps_private_keys(&text, &changed) && !keeps_private_keys(&text, &cert), "{label}");
            }
        }
        // The rows of a key that lost its BEGIN line, right after a certificate.
        let row = body(ALNUM, 64);
        let clean = redact_private_keys(&format!("{cert}\nMIIEpAIBAAKC{}\n{row}\n", &row[..52]));
        assert!(clean.starts_with(&cert) && !clean[cert.len()..].contains(&row[..12]), "{clean}");
    }

    #[test]
    fn names_in_a_call_stay_and_a_key_in_a_call_goes() {
        let (begin, end) = ("-----BEGIN PRIVATE KEY-----", "-----END PRIVATE KEY-----");
        for text in [
            format!("pem = \"{begin}\\n\" + arrayBufferToBase64String(exportedPkcs8PrivateKey) + \"\\n{end}\";\n"),
            format!("s = \"{begin}\\n\"\n  + Base64Utils.encodeToBase64String(exportedPkcs8PrivateKey)\n  + \"\\n{end}\";\n"),
        ] {
            assert_eq!(redact_text(&text), text);
        }
        let short = format!("MC4CAQAwBQYDK2VwBCIEI{}", body(ALNUM, 43));
        let long = format!("MIIEpAIBAAKC{}", body(ALNUM, 52 + 64 * 20));
        for letters in [&short, &long] {
            let rows: Vec<&str> = letters.as_bytes().chunks(64).map(|row| std::str::from_utf8(row).unwrap()).collect();
            let block = format!("{begin}\n{}\n{end}", rows.join("\n"));
            let quoted: Vec<String> = block.lines().map(|line| format!("\"{line}\\n\"")).collect();
            for text in [
                format!("parse({});", quoted.join(" + ")),
                format!("parse({});", quoted.join(" +\n  ")),
                format!("parse(\"{}\")", rows.join("\" + \"")),
                format!("Buffer.from(`{block}`)"),
                format!("Buffer.from(`{}`)", rows.join("\n")),
                format!("\"{begin}\" + wrap({letters}) + \"{end}\""),
                format!("load({block})"),
            ] {
                for clean in [redact_private_keys(&text), redact_text(&text)] {
                    assert!(rows.iter().filter(|row| row.len() > 12).all(|row| !clean.contains(&row[..12])), "{clean}");
                }
            }
        }
    }

    #[test]
    fn a_key_in_very_short_lines_goes() {
        let (begin, end) = ("-----BEGIN PRIVATE KEY-----", "-----END PRIVATE KEY-----");
        for (letters, width) in [64, 1200].into_iter().flat_map(|letters| [4, 8, 11].map(|width| (letters, width))) {
            let key = body(ALNUM, letters);
            let rows: Vec<&str> = key.as_bytes().chunks(width).map(|row| std::str::from_utf8(row).unwrap()).collect();
            for between in ["\n", "\r\n", "\n  ", "\\n", " ", "\",\n  \"", "\\n\\\n", " |\n| "] {
                let text = format!("a: 1\n{begin}{between}{}{between}{end}\nb: 2\n", rows.join(between));
                for clean in [redact_private_keys(&text), redact_text(&text)] {
                    let shown = clean.split_once(begin).unwrap().1.split_once(end).unwrap().0.replace("[PRIVATE_KEY]", "");
                    assert!(!shown.replace("\\n", "").contains(|c: char| c.is_ascii_alphanumeric()), "{width}: {clean}");
                }
            }
        }
        for words in [
            "Paste the 2048 bit key that you made in Step 3 here and nothing else",
            "YOUR KEY GOES HERE AND IT HAS 2048 BITS OR MORE THAN THAT",
            "<Your PKCS8 Key In Base64, 26 Lines Of 64 Letters Each>",
        ] {
            let text = format!("{begin}\n{words}\n{end}\n");
            assert_eq!(redact_text(&text), text);
        }
        let code = format!(
            "const HEADER = '{begin}';\nconst LINE_LENGTH = 64;\nconst ALGORITHM = {{ name: 'RSA-OAEP', hash: 'SHA-256' }};\nconst FOOTER = '{end}';\n"
        );
        assert_eq!(redact_text(&code), code);
        assert!(keeps_private_keys(&code, &code.replace("64", "76")));
    }

    #[test]
    fn a_hostile_file_is_gone_through_once() {
        let first = format!("MIIEpAIBAAKC{}", body(ALNUM, 52));
        let (begin, end) = ("-----BEGIN PRIVATE KEY-----", "-----END PRIVATE KEY-----");
        let parts = [
            format!("Comment: {begin}\n"),
            format!("Comment: {end}\n"),
            format!("{begin}{}", "\n".repeat(20)),
            format!("{}{end}", "\n".repeat(20)),
            format!("{begin} "),
            "-----BEGIN CERTIFICATE-----\n".into(),
            format!("{begin}\n-----END CERTIFICATE-----\n"),
            format!("{first}\n-----BEGIN A-----\n"),
            "Abc1(".into(),
            "Ab1\n".into(),
            format!("{begin}\\n"),
            format!("{end}\\n{begin}"),
            format!("{first}\n"),
            format!("x {first}\n(y) {first}\n"),
            format!("{first}\nab\n\n"),
            format!("Version: {first}\n"),
            format!("{first} "),
            "MII\\/".into(),
            "-----BEGIN ".into(),
            "\"kty\"\"d\":\"".into(),
            "\\".into(),
        ];
        let once = |part: &str| {
            for text in [part.repeat((10 << 20) / part.len()), format!("{begin}\n{}\n{end}", part.repeat((1 << 20) / part.len()))] {
                let started = std::time::Instant::now();
                assert!(!redact_private_keys(&text).contains(&first), "{part}");
                // From every mark anew it would take hours.
                let most = std::time::Duration::from_secs(if cfg!(windows) { 180 } else { 60 });
                assert!(started.elapsed() < most, "{part}: {:?}", started.elapsed());
            }
        };
        std::thread::scope(|all| {
            for some in parts.chunks(4) {
                all.spawn(move || some.iter().for_each(|part| once(part)));
            }
        });
    }

    #[test]
    fn a_new_text_has_to_keep_every_piece_of_a_key() {
        for (label, _, block) in keys() {
            let old = format!("port = 1\n{block}\nend\n");
            assert!(keeps_private_keys(&old, &old.replace("port = 1", "port = 2\n# [PRIVATE_KEY]")), "{label}");
            assert!(keeps_private_keys(&old, &format!("tls:\n  {}", old.replace('\n', "\n  "))), "{label}");
            assert!(!keeps_private_keys(&old, &redact_private_keys(&old)), "{label}");
            assert!(!keeps_private_keys(&old, ""), "{label}");
            for (at, _) in block.lines().enumerate().filter(|(_, line)| line.len() >= 40 && !line.contains(['-', ':'])) {
                let without: Vec<&str> = block.lines().enumerate().filter(|(row, _)| *row != at).map(|(_, line)| line).collect();
                assert!(!keeps_private_keys(&old, &without.join("\n")), "{label}, line {at}");
            }
            // Of two copies both have to stay.
            assert!(!keeps_private_keys(&format!("{block}\n{block}\n"), &format!("{block}\n")), "{label}");
        }
        assert!(keeps_private_keys("[PRIVATE_KEY] and -----BEGIN PRIVATE KEY-----", ""));
    }

    #[test]
    fn what_only_looks_like_a_key_stays() {
        let row = body(ALNUM, 64);
        let rows = format!("{row}\n").repeat(5);
        let banner = "-".repeat(70);
        for text in [
            format!("-----BEGIN CERTIFICATE-----\nMIIDazCCAlOgAwIBAgIU{}\n{rows}-----END CERTIFICATE-----\n", &row[..44]),
            format!(
                "a.pem:1:-----BEGIN PUBLIC KEY-----\na.pem:2:MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8A{}\na.pem:3:-----END PUBLIC KEY-----\n",
                &row[..32]
            ),
            format!("picture:\n{rows}"),
            format!("background: url(data:image/png;base64,iVBORw0KGgo{row}{row})"),
            format!("      \"integrity\": \"sha512-{row}{}==\",\n", &row[..22]).repeat(3),
            format!("{}  a.txt\n{}  b.txt\n", body(HEX, 64), body(HEX, 64)),
            format!("{0}\n{0}\n", body(HEX, 40)),
            format!("// {banner}\n// src/components/navigation/sidebar\n// {banner}\n"),
            format!("!function(e,t){{var n=\"{row}\";return n}}(this);"),
            // Code about keys, and what comes after a key of another file.
            "return [\n  '-----BEGIN PRIVATE KEY-----',\n  body,\n  '-----END PRIVATE KEY-----',\n].join('\\n');\n".into(),
            "if raw\n    out\n  else\n    \"-----END PRIVATE KEY-----\"\n".into(),
            "key: |\n  -----BEGIN PRIVATE KEY-----\n  REPLACE_ME\n  changeit\n  -----END PRIVATE KEY-----\n".into(),
            "s.replace(\"-----BEGIN PRIVATE KEY-----\", \"\").replace(\"-----END PRIVATE KEY-----\", \"\"); path = \"src/components/navigation/Sidebar2\"".into(),
            "if text.contains(\"-----BEGIN PRIVATE KEY-----\") {\n    return crates/daemon/source/handlers\n}\n".into(),
            format!("a.rs:1:-----BEGIN PRIVATE KEY-----\nweb/lock.json:7:      \"integrity\": \"sha512-{row}\"\n"),
            format!("web/lock.json:7:      \"integrity\": \"sha512-{row}\"\na.rs:1:-----END PRIVATE KEY-----\n"),
        ] {
            assert_eq!(redact_text(&text), text);
        }
    }

    #[test]
    fn knows_which_environment_variables_are_secret() {
        for name in ["OPENAI_API_KEY", "GITHUB_TOKEN", "AWS_SECRET_ACCESS_KEY", "DB_PASSWORD", "github_pat", "STRIPE_KEY", "TOKEN"] {
            assert!(is_secret_env_name(name), "{name}");
        }
        for name in ["PATH", "PWD", "OLDPWD", "HOME", "SSH_AUTH_SOCK", "MAX_TOKENS", "GOOGLE_APPLICATION_CREDENTIALS", "PUBLIC_KEY"] {
            assert!(!is_secret_env_name(name), "{name}");
        }
    }
}
