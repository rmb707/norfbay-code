//! Spoken numbers in Riku's transcripts, written the way people type them.
//!
//! A run of number words is rewritten only when the whole run is one well-formed number or
//! year. Anything ambiguous ("six thirty", "twenty four seven") stays in words, because a
//! wrong number is worse than a spelled one. PrivateFlow's apps and server share these
//! rules and test cases.

const UNITS: [&str; 9] = ["one", "two", "three", "four", "five", "six", "seven", "eight", "nine"];
const TEENS: [&str; 10] = ["ten", "eleven", "twelve", "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen"];
const TENS: [&str; 8] = ["twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];
const ORDINALS: &str = "first second third fourth fifth sixth seventh eighth ninth";
const MILESTONES: [(&str, &str); 9] = [
    ("tenth", "10th"),
    ("twentieth", "20th"),
    ("thirtieth", "30th"),
    ("fortieth", "40th"),
    ("fiftieth", "50th"),
    ("sixtieth", "60th"),
    ("seventieth", "70th"),
    ("eightieth", "80th"),
    ("ninetieth", "90th"),
];
const LATER_ORDINALS: &str = "eleventh twelfth thirteenth fourteenth fifteenth sixteenth seventeenth eighteenth nineteenth \
     hundredth thousandth";
const FRACTIONS: &str = "hundredth hundredths thousandth thousandths millionth billionth";
const MILESTONE_NOUNS: &str = "anniversary anniversaries century centuries amendment edition birthday floor congress session \
     parliament decade percentile minute hour day";
const MEASURES: &str = "year years month months week weeks day days hour hours minute minutes second seconds degree degrees \
     meter meters kilogram kilograms kilometer kilometers mile miles foot feet inch inches pound pounds gram grams";
const YEAR_CUES: &str = "in since by until till from during before after around circa year of january february march april \
     may june july august september october november december";
const VAGUE: &str = "few couple several many";
const JOINS: &str = "or to and";

fn listed(list: &str, word: &str) -> bool {
    list.split_whitespace().any(|item| item == word)
}

fn unit(word: &str) -> Option<u64> {
    UNITS.iter().position(|item| *item == word).map(|at| at as u64 + 1)
}

fn tens(word: &str) -> Option<u64> {
    TENS.iter().position(|item| *item == word).map(|at| (at as u64 + 2) * 10)
}

fn scale(word: &str) -> Option<u64> {
    match word {
        "hundred" => Some(100),
        "thousand" => Some(1000),
        _ => None,
    }
}

fn magnitude(word: &str) -> Option<u64> {
    match word {
        "million" => Some(1_000_000),
        "billion" => Some(1_000_000_000),
        "trillion" => Some(1_000_000_000_000),
        _ => None,
    }
}

fn century(word: &str) -> Option<u64> {
    match word {
        "eighteen" => Some(1800),
        "nineteen" => Some(1900),
        "twenty" => Some(2000),
        _ => None,
    }
}

fn currency(word: &str) -> Option<&'static str> {
    match word {
        "dollar" | "dollars" => Some("$"),
        "euro" | "euros" => Some("€"),
        _ => None,
    }
}

fn is_number(word: &str) -> bool {
    word == "zero" || unit(word).is_some() || tens(word).is_some() || scale(word).is_some() || TEENS.contains(&word)
}

/// Tokens, the whitespace before each, and the trailing whitespace.
fn tokenize(text: &str) -> (Vec<String>, Vec<String>, String) {
    let (mut tokens, mut gaps, mut gap) = (Vec::new(), Vec::new(), String::new());
    let mut chars = text.chars().peekable();
    let letter = |c: char| c.is_alphabetic() || c == '\'' || c == '’';
    while let Some(c) = chars.next() {
        if c.is_whitespace() {
            gap.push(c);
            continue;
        }
        let mut token = String::from(c);
        if letter(c) {
            while let Some(next) = chars.next_if(|next| letter(*next)) {
                token.push(next);
            }
        } else if c.is_ascii_digit() {
            while let Some(next) = chars.next_if(char::is_ascii_digit) {
                token.push(next);
            }
        }
        tokens.push(token);
        gaps.push(std::mem::take(&mut gap));
    }
    (tokens, gaps, gap)
}

fn below_hundred(words: &[&str]) -> Option<u64> {
    match words {
        [word] => unit(word).or_else(|| TEENS.iter().position(|item| item == word).map(|at| at as u64 + 10)).or_else(|| tens(word)),
        [first, second] => Some(tens(first)? + unit(second)?),
        _ => None,
    }
}

/// `[count] scale [and] [rest]`, or a plain smaller number when the scale is absent.
fn scaled(words: &[&str], name: &str, below: &dyn Fn(&[&str]) -> Option<u64>) -> Option<u64> {
    let Some(at) = words.iter().position(|word| *word == name) else {
        return below(words);
    };
    let count = if at == 0 { 1 } else { below(&words[..at])? };
    let mut rest = &words[at + 1..];
    if rest.first() == Some(&"and") {
        rest = &rest[1..];
    }
    let tail = if rest.is_empty() { 0 } else { below(rest)? };
    Some(count * scale(name)? + tail)
}

fn cardinal(words: &[&str]) -> Option<u64> {
    if words == ["zero"] {
        return Some(0);
    }
    scaled(words, "thousand", &|rest| scaled(rest, "hundred", &below_hundred))
}

/// "nineteen ninety eight", "twenty oh five"; "twenty thirty" only after a word such as "in".
fn year(words: &[&str], cue: &str) -> Option<u64> {
    if words.len() < 2 {
        return None;
    }
    let base = century(words[0])?;
    if words[1] == "oh" {
        return if words.len() == 3 { Some(base + unit(words[2])?) } else { None };
    }
    let rest = below_hundred(&words[1..])?;
    let ambiguous = words[0] == "twenty" && words.len() == 2 && tens(words[1]).is_some() && !listed(YEAR_CUES, cue);
    (rest >= 10 && !ambiguous).then_some(base + rest)
}

fn digits(value: u64) -> String {
    let plain = value.to_string();
    if value < 10_000 {
        return plain;
    }
    let mut grouped = String::new();
    for (at, digit) in plain.chars().enumerate() {
        if at > 0 && (plain.len() - at).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

struct Words {
    tokens: Vec<String>,
    gaps: Vec<String>,
    low: Vec<String>,
}

impl Words {
    fn word(&self, at: usize) -> &str {
        self.low.get(at).map_or("", String::as_str)
    }

    fn before(&self, at: usize) -> &str {
        if at == 0 { "" } else { self.word(at - 1) }
    }

    /// A hyphen with no space on either side.
    fn glued(&self, at: usize) -> bool {
        at > 0 && at + 1 < self.low.len() && self.tokens[at] == "-" && self.gaps[at].is_empty() && self.gaps[at + 1].is_empty()
    }

    /// The longest stretch of number words from `start`, and the index after it.
    fn run(&self, start: usize) -> (Vec<&str>, usize) {
        let (mut words, mut at): (Vec<&str>, usize) = (Vec::new(), start);
        while at < self.low.len() {
            let word = self.word(at);
            let last = words.last().copied();
            if is_number(word)
                || (word == "and" && last.is_some_and(|w| scale(w).is_some()) && is_number(self.word(at + 1)))
                || (word == "oh" && words.len() == 1 && century(words[0]).is_some() && unit(self.word(at + 1)).is_some())
            {
                words.push(word);
            } else if !(self.glued(at)
                && last.is_some_and(|w| (tens(w).is_some() && unit(self.word(at + 1)).is_some()) || scale(self.word(at + 1)).is_some()))
            {
                break;
            }
            at += 1;
        }
        (words, at)
    }

    fn keep(&self, out: &mut String, start: usize, end: usize) -> usize {
        for at in start..end {
            out.push_str(&self.gaps[at]);
            out.push_str(&self.tokens[at]);
        }
        end
    }

    /// Where "two or three hundred" or "ten to twenty dollars" ends: two numbers that share
    /// one scale or unit stay in words, because "two or 300" says something else. `None` when
    /// the second stands alone.
    fn shared(&self, value: u64, decimals: &str, start: usize) -> Option<usize> {
        let article = self.word(start) == "a" && scale(self.word(start + 1)).is_some();
        let (words, end) = self.run(if article { start + 1 } else { start });
        cardinal(&words)?;
        let count = match words.iter().rposition(|word| scale(word).is_some()) {
            Some(at) => cardinal(&words[..at]).filter(|count| *count != 0).unwrap_or(1),
            None => 0,
        };
        let unit = self.word(end);
        let money = currency(unit).is_some() || (magnitude(unit).is_some() && currency(self.word(end + 1)).is_some());
        let small = value < 10
            && decimals.is_empty()
            && (magnitude(unit).is_some() || listed(MEASURES, unit) || unit == "percent" || unit == "per");
        (count > value || money || small).then_some(end)
    }
}

/// Rewrites unambiguous spoken numbers; everything else is returned unchanged.
pub(crate) fn normalize_text(text: &str) -> String {
    let (tokens, gaps, trailing) = tokenize(text);
    let low = tokens.iter().map(|token| token.to_lowercase()).collect();
    let all = Words { tokens, gaps, low };
    let count = all.low.len();
    let mut out = String::new();
    let mut i = 0;
    while i < count {
        let first_word = all.word(i);
        if let Some((_, written)) = MILESTONES.iter().find(|(word, _)| *word == first_word)
            && listed(MILESTONE_NOUNS, all.word(i + 1))
        {
            out.push_str(&all.gaps[i]);
            out.push_str(written);
            i += 1;
            continue;
        }
        let article = first_word == "a" && scale(all.word(i + 1)).is_some();
        if !is_number(first_word) && !article {
            i = all.keep(&mut out, i, i + 1);
            continue;
        }
        let first = if article { i + 1 } else { i };
        let (mut words, mut end) = all.run(first);
        let before = all.before(i);
        let mut value = cardinal(&words);
        while value.is_none() && words.contains(&"and") && year(&words, before).is_none() {
            // "one hundred and two hundred" is two numbers.
            let cut = words.iter().rposition(|word| *word == "and").unwrap_or_default();
            words.truncate(cut);
            end = (first..end).rev().find(|at| all.word(*at) == "and").unwrap_or(first);
            value = cardinal(&words);
        }
        let as_year = if value.is_none() { year(&words, before) } else { None };

        let mut unit_word = all.word(end);
        let last = words.last().copied().unwrap_or_default();
        let glued_ordinal = all.glued(end) && listed(ORDINALS, all.word(end + 1));
        if (value.is_none() && as_year.is_none())
            || magnitude(before).is_some()
            || before.chars().next().is_some_and(|c| c.is_ascii_digit())
            || (words.first().is_some_and(|w| scale(w).is_some())
                && (listed(VAGUE, before) || before == "half" || (before == "of" && !article)))
            || (i >= 2 && all.glued(i - 1) && unit(all.word(i - 2)).is_some())
            || (all.glued(end) && unit(all.word(end + 1)).is_some())
            || listed(FRACTIONS, unit_word)
            || ((tens(last).is_some() || scale(last).is_some()) && (listed(ORDINALS, unit_word) || glued_ordinal))
        {
            i = all.keep(&mut out, i, end);
            continue;
        }
        if scale(last).is_some() {
            let after = if unit_word == "and" || all.glued(end) { end + 1 } else { end };
            let next = all.word(after);
            if listed(ORDINALS, next) || listed(LATER_ORDINALS, next) || MILESTONES.iter().any(|(word, _)| *word == next) {
                i = all.keep(&mut out, i, after + 1); // "the two hundred and fiftieth"
                continue;
            }
        }
        if let Some(year) = as_year {
            let follows = if all.glued(end) { all.word(end + 1) } else { unit_word };
            if listed(MEASURES, follows) || currency(follows).is_some() || follows == "percent" || follows == "per" {
                i = all.keep(&mut out, i, end);
            } else {
                out.push_str(&all.gaps[i]);
                out.push_str(&year.to_string());
                i = end;
            }
            continue;
        }
        let Some(value) = value else {
            i = all.keep(&mut out, i, end);
            continue;
        };

        let mut decimals = String::new();
        if unit_word == "point" {
            let mut at = end + 1;
            while unit(all.word(at)).is_some() || all.word(at) == "zero" || all.word(at) == "oh" {
                decimals.push_str(&unit(all.word(at)).unwrap_or(0).to_string());
                at += 1;
            }
            if !decimals.is_empty() {
                decimals.insert(0, '.');
                end = at;
                unit_word = all.word(at);
            }
        }
        if listed(JOINS, unit_word)
            && let Some(both) = all.shared(value, &decimals, end + 1)
        {
            i = all.keep(&mut out, i, both);
            continue;
        }
        let percent = unit_word == "percent" || (unit_word == "per" && all.word(end + 1) == "cent");
        let large = magnitude(unit_word).is_some() || (unit_word == "thousand" && !decimals.is_empty());
        let exact = percent || large || currency(unit_word).is_some();
        if (!decimals.is_empty() && before == "at" && value == 1 && !exact && !listed(MEASURES, unit_word))
            // "at one point two people left", "a hundred people"
            || (words.len() == 1 && scale(words[0]).is_some() && !exact)
        {
            i = all.keep(&mut out, i, end);
            continue;
        }

        let mut number = digits(value) + &decimals;
        if large {
            let total = value * magnitude(unit_word).unwrap_or(1000);
            let mut at = end + 1;
            let joined = all.word(at) == "and";
            let (tail, after) = all.run(if joined { at + 1 } else { at });
            if !tail.is_empty() && !joined {
                match cardinal(&tail) {
                    Some(rest) if decimals.is_empty() && magnitude(all.word(after)).is_none() => {
                        number = digits(total + rest);
                        end = after;
                    }
                    _ => {
                        i = all.keep(&mut out, i, after);
                        continue;
                    }
                }
            } else {
                number = format!("{number}{}{}", all.gaps[end], all.tokens[end]);
                at = end + 1;
                end = at;
            }
            if let Some(sign) = currency(all.word(end)) {
                number.insert_str(0, sign);
                end += 1;
            }
        } else if percent {
            number.push('%');
            end += if unit_word == "percent" { 1 } else { 2 };
        } else if let Some(sign) = currency(unit_word) {
            number.insert_str(0, sign);
            end += 1;
        } else if value < 10 && decimals.is_empty() && !(listed(MEASURES, unit_word) && value >= 2) {
            i = all.keep(&mut out, i, end);
            continue;
        }
        out.push_str(&all.gaps[i]);
        out.push_str(&number);
        i = end;
    }
    out + &trailing
}

#[cfg(test)]
mod tests {
    #[test]
    fn matches_the_cases_the_privateflow_apps_pass() {
        let cases: Vec<(String, String)> = serde_json::from_str(include_str!("../tests/data/itn-vectors.json")).expect("cases");
        assert!(cases.len() > 60);
        for (spoken, written) in cases {
            assert_eq!(super::normalize_text(&spoken), written, "for {spoken:?}");
        }
    }
}
