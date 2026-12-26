use base64::Engine as _;
use nb_core::files::Temporary;
use nb_core::inside;
use regex::Regex;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{Read as _, Seek as _};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

const MAX_PDF_ATTACHMENTS: usize = 3;
/// Larger images are scaled down where the system can do that.
const MAX_DIRECT_IMAGE_BYTES: u64 = 1_200_000;
/// Anthropic refuses an image above 10 MB, counted after base64 adds a third.
const MAX_IMAGE_BYTES: u64 = 7_400_000;
/// Providers refuse whole requests above about 30 MB, again counted after base64.
const MAX_MEDIA_CHARS: usize = 24_000_000;
/// Anthropic takes only smaller pictures once a request has more than 20.
const MAX_EARLIER_IMAGES: usize = 20;
/// The longest path a Mac accepts.
const LONGEST_PATH: usize = 1024;
const MAX_RAW_PDF_DOC_BYTES: u64 = 8 * 1024 * 1024;
const MAX_PDF_TEXT_CHARS: usize = 24_000;

/// The type of an image by its content: a screenshot saved under the wrong extension is common, and
/// providers refuse an image whose declared type is wrong.
fn image_mime(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        _ => None,
    }
}

/// Where a file that a message points to can start.
static START: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\([<`]?|file:///?)(/|[A-Za-z]:[\\/])").expect("valid regex"));

/// The words of an agent, so that they point to no file any more. In an answer they would load what the agent chose, as if
/// the person had attached it.
pub fn without_files(words: &str) -> String {
    // Right after `file:`, because `file:// /` and three slashes in front of a drive still have a path in them.
    static LEAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\([<`]?|file:)((?://)?/|[A-Za-z]:[\\/])").expect("valid regex"));
    LEAD.replace_all(words, "$1 $2").into_owned()
}

/// What the person answered. An option that they picked is in the words of the agent.
pub fn answer_to(options: &[String], answer: &str) -> String {
    let is_picked = options.iter().any(|option| option.trim() == answer.trim());
    if is_picked { without_files(answer) } else { answer.into() }
}

/// The pictures and PDFs a message points to, in order and without repeats: Markdown links, the
/// composer's "Attached file" lines and `file://` addresses. Not those that only a quote names: other people wrote that,
/// and would get to see files of this computer. `tools::only_sent` says when it is only about those in the folder for
/// attachments.
pub fn extract_attached_media_paths(text: &str, only_sent: bool) -> (Vec<PathBuf>, Vec<PathBuf>) {
    static QUOTES: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?s)<quoted-material\b.*?(?:</quoted-material>|$)").expect("valid regex"));
    static END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(?:pdf|png|jpe?g|webp|gif|heic|bmp|tiff?)").expect("valid regex"));

    let text = &*QUOTES.replace_all(text, "");
    let mut images: Vec<PathBuf> = Vec::new();
    let mut pdfs: Vec<PathBuf> = Vec::new();
    let sent = nb_core::nb_home_dir().join("attachments");
    let may_go = |path: &Path| !only_sent || path.parent() == Some(&*sent);
    for start in START.captures_iter(text).filter_map(|start| start.get(2)) {
        let line = text[start.start()..].lines().next().unwrap_or_default();
        let line = &line[..line.floor_char_boundary(LONGEST_PATH)];
        // A name can hold spaces and every kind of bracket, so only the disk can tell where it ends.
        let found = END.find_iter(line).map(|end| Path::new(&line[..end.end()])).find(|path| may_go(path) && inside::is_file(path));
        let Some(path) = found.map(Path::to_path_buf) else {
            continue;
        };
        let is_pdf = path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"));
        let list = if is_pdf { &mut pdfs } else { &mut images };
        if !list.contains(&path) && (!is_pdf || list.len() < MAX_PDF_ATTACHMENTS) {
            list.push(path);
        }
    }
    (images, pdfs)
}

/// Starts the result of `ask_user`.
pub(crate) const ANSWER: &str = "USER_INPUT_ANSWER: ";

/// How much can still go along with a request. Filled from the newest message back, so that a picture
/// can still be asked about later.
pub struct Room {
    chars: usize,
    images: usize,
    only_sent: bool,
}

impl Room {
    pub fn new(only_sent: bool) -> Self {
        Self { chars: MAX_MEDIA_CHARS, images: MAX_EARLIER_IMAGES, only_sent }
    }

    fn take(&mut self, chars: usize) -> bool {
        let fits = chars <= self.chars;
        if fits {
            self.chars -= chars;
        }
        fits
    }
}

/// Whether this is a photo as iPhones save them, which neither browsers nor models can read.
pub fn is_heic(bytes: &[u8]) -> bool {
    bytes.get(4..8) == Some(b"ftyp")
        && matches!(bytes.get(8..12), Some(b"heic" | b"heix" | b"heim" | b"heis" | b"hevc" | b"mif1" | b"msf1"))
}

/// Saves a picture as a JPEG of at most `side` pixels each way, with what the system has: `sips` on a
/// Mac, ImageMagick elsewhere. `false` when it can't read the picture.
pub fn save_as_jpeg(from: &Path, to: &Path, side: u32) -> bool {
    let copy;
    let mut tool;
    let mut input = std::process::Stdio::null();
    if cfg!(target_os = "macos") {
        let Some(own) = own_copy(from) else { return false };
        copy = own;
        let from = copy.as_deref().unwrap_or(from);
        tool = Command::new("/usr/bin/sips");
        tool.args(["-Z", &side.to_string(), "-s", "format", "jpeg", "-s", "formatOptions", "82"]);
        tool.arg(from).arg("--out").arg(to);
    } else {
        let Ok(mut picture) = inside::open(from) else { return false };
        let mut start = [0; 12];
        let _ = picture.read(&mut start);
        // ImageMagick also reads formats that run programs, so it is told what this one is.
        let format = match image_mime(&start) {
            Some(mime) => mime.trim_start_matches("image/"),
            None if is_heic(&start) => "heic",
            None => return false,
        };
        if picture.rewind().is_err() {
            return false;
        }
        input = picture.into();
        tool = Command::new("convert");
        tool.arg(format!("{format}:-[0]")).args(["-auto-orient", "-resize", &format!("{side}x{side}>"), "-quality", "82"]).arg(to);
    }
    let done = tool.stdin(input).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status();
    done.is_ok_and(|status| status.success()) && to.is_file()
}

/// Loads & base64-encodes a local image for multimodal LLM input, scaling down huge screenshots and
/// photos first so vision models never OOM or hit payload limits.
pub fn encode_image_for_vision(path: &Path) -> Option<(String, String)> {
    let meta = inside::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > 40 * 1024 * 1024 {
        return None;
    }
    let as_is = |limit: u64| {
        if meta.len() > limit {
            return None;
        }
        let bytes = inside::read(path).ok()?;
        let mime = image_mime(&bytes)?;
        Some((mime.to_string(), base64::engine::general_purpose::STANDARD.encode(bytes)))
    };
    if let Some(image) = as_is(MAX_DIRECT_IMAGE_BYTES) {
        return Some(image);
    }

    let smaller = std::env::temp_dir().join(format!("nb-vis-{}.jpg", nb_core::new_id("img")));
    let bytes = save_as_jpeg(path, &smaller, 1568).then(|| std::fs::read(&smaller).ok()).flatten();
    let _ = std::fs::remove_file(&smaller);
    if let Some(bytes) = bytes.filter(|bytes| !bytes.is_empty() && bytes.len() <= 4 * 1024 * 1024) {
        return Some(("image/jpeg".into(), base64::engine::general_purpose::STANDARD.encode(bytes)));
    }

    as_is(MAX_IMAGE_BYTES)
}

/// The images to send with a message, and what to tell the model about those that can't be sent.
pub(crate) fn attached_images(images: &[PathBuf], room: &mut Room) -> (Vec<(String, String)>, Option<String>) {
    let mut encoded = Vec::new();
    let mut left_out = Vec::new();
    // The newest pictures go along however many there are.
    let newest = room.images == MAX_EARLIER_IMAGES;
    for path in images {
        let wanted = newest || room.images > 0;
        match wanted.then(|| encode_image_for_vision(path)).flatten().filter(|(_, data)| room.take(data.len())) {
            Some(image) => {
                room.images = room.images.saturating_sub(1);
                encoded.push(image);
            }
            None => left_out.push(path.as_path()),
        }
    }
    let note = (!left_out.is_empty()).then(|| not_sent("they are too large, too many or not a common image format", &left_out));
    (encoded, note)
}

/// Said to the model, because it answers as if nothing was attached otherwise.
fn not_sent(why: &str, files: &[&Path]) -> String {
    let names: Vec<_> = files.iter().filter_map(|file| file.file_name()).map(|name| format!("`{}`", name.to_string_lossy())).collect();
    format!("\n\n[You were not given these attachments, because {why}: {}. Tell the user so if you haven't yet.]", names.join(", "))
}

/// A file for another program to read. Where somebody else can put links its name could lead to something else by then, so
/// there the program gets a copy of it. `None` when there is no such file.
pub(crate) fn own_copy(path: &Path) -> Option<Option<Temporary>> {
    let file = inside::place(path).ok().filter(|file| file.metadata().is_ok_and(|meta| meta.is_file()))?;
    if !nb_core::outside::is_apart(path) {
        return Some(None);
    }
    let copy = Temporary::at(std::env::temp_dir().join(nb_core::new_id("nb-read")));
    file.copy_to(&inside::place(&copy).ok()?).ok()?;
    Some(Some(copy))
}

/// Extracts readable text from a local PDF using `pdftotext` (if present) or macOS native Apple
/// PDFKit via JXA (`osascript -l JavaScript`) with zero third-party dependencies.
pub fn extract_pdf_text(path: &Path) -> Option<String> {
    let copy = own_copy(path)?;
    let path = copy.as_deref().unwrap_or(path);
    // 1. Fast path: poppler `pdftotext` when installed
    if let Ok(out) = Command::new("pdftotext")
        .args(["-layout", "-q"])
        .arg(path)
        .arg("-")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        && out.status.success()
    {
        let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !txt.is_empty() {
            return Some(truncate_pdf_text(&txt));
        }
    }

    // 2. Native macOS Apple PDFKit via osascript JXA (instant, zero install)
    #[cfg(target_os = "macos")]
    {
        let script = r#"
ObjC.import('PDFKit');
ObjC.import('Foundation');
function run(argv) {
  var p = argv[0];
  var url = $.NSURL.fileURLWithPath(p);
  var doc = $.PDFDocument.alloc.initWithURL(url);
  if (!doc || doc.isNil()) return "";
  var count = doc.pageCount;
  var parts = ["[PDF Pages: " + count + "]"];
  var total = 0;
  for (var i = 0; i < count && total < 26000; i++) {
    var page = doc.pageAtIndex(i);
    if (!page || page.isNil()) continue;
    var s = ObjC.unwrap(page.string) || "";
    if (s.trim().length > 0) {
      parts.push("--- Page " + (i + 1) + " ---\n" + s);
      total += s.length;
    }
  }
  return parts.join("\n\n");
}
"#;
        if let Ok(out) = Command::new("/usr/bin/osascript")
            .args(["-l", "JavaScript", "-e", script, "--"])
            .arg(path)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            && out.status.success()
        {
            let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !txt.is_empty() {
                return Some(truncate_pdf_text(&txt));
            }
        }
    }
    None
}

fn truncate_pdf_text(txt: &str) -> String {
    let (head, left_out) = nb_core::beginning(txt, MAX_PDF_TEXT_CHARS);
    if left_out > 0 { format!("{head}\n[... PDF text truncated at {MAX_PDF_TEXT_CHARS} chars ...]") } else { head }
}

/// Returns whether an OpenAI-compat provider/model target safely accepts multimodal `image_url` parts.
pub fn openai_model_supports_vision(provider_id: &str, model: &str) -> bool {
    let m = model.to_ascii_lowercase();
    if m.contains("deepseek") || m.contains("local-fast") || m.contains("local-audio") {
        return false;
    }
    if provider_id == "fleet-local" {
        return ["vision", "gemma4", "vl", "auto", "coder", "glimmer"].iter().any(|word| m.contains(word))
            || nb_core::own_models().include(model);
    }
    m.contains("vision")
        || m.contains("gpt-4o")
        || m.contains("gpt-5")
        || m.contains("gpt-6")
        || m.contains("gemini")
        || m.contains("claude")
        || m.contains("qwen")
        || m.contains("gemma")
        || m.contains("grok")
        || m.contains("vl")
}

/// Adds the text of the attached PDFs to a message.
fn add_pdf_text(message: &mut String, pdfs: &[PathBuf]) {
    // Every later message needs the same text again, and on a Mac reading it takes a while.
    static READ: LazyLock<Mutex<HashMap<(PathBuf, SystemTime), Option<String>>>> = LazyLock::new(Mutex::default);
    let mut unread = Vec::new();
    for pdf in pdfs {
        let saved = inside::metadata(pdf).and_then(|meta| meta.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
        let mut read = READ.lock().unwrap_or_else(|e| e.into_inner());
        match read.entry((pdf.clone(), saved)).or_insert_with(|| extract_pdf_text(pdf)) {
            Some(text) => {
                let name = pdf.file_name().and_then(|n| n.to_str()).unwrap_or("document.pdf");
                message.push_str(&format!("\n\n[Attached PDF Text — `{name}`]:\n{text}"));
            }
            None => unread.push(pdf.as_path()),
        }
    }
    if !unread.is_empty() {
        message.push_str(&not_sent("no text could be read from them", &unread));
    }
}

/// Builds a user message for an OpenAI-compatible server: PDFs as text, images as `image_url` parts.
pub fn build_openai_user_content(text: &str, supports_vision: bool, room: &mut Room) -> Value {
    let (images, pdfs) = extract_attached_media_paths(text, room.only_sent);
    let mut message = text.to_string();
    add_pdf_text(&mut message, &pdfs);
    if images.is_empty() {
        return json!(message);
    }
    if !supports_vision {
        message.push_str(&not_sent("this model can't see images", &images.iter().map(PathBuf::as_path).collect::<Vec<_>>()));
        return json!(message);
    }
    let (encoded, note) = attached_images(&images, room);
    message.push_str(&note.unwrap_or_default());
    if encoded.is_empty() {
        return json!(message);
    }
    let mut parts = vec![json!({ "type": "text", "text": message })];
    parts.extend(
        encoded
            .into_iter()
            .map(|(mime, data)| json!({ "type": "image_url", "image_url": { "url": format!("data:{mime};base64,{data}") } })),
    );
    Value::Array(parts)
}

/// Whether this is what somebody answered to `ask_user`, with pictures or PDFs that its text alone doesn't show.
pub(crate) fn is_answer_with_media(output: &str, only_sent: bool) -> bool {
    output.starts_with(ANSWER) && {
        let (images, pdfs) = extract_attached_media_paths(output, only_sent);
        !images.is_empty() || !pdfs.is_empty()
    }
}

/// Takes the pictures and PDFs out of a conversation after a server refused them. False when there were none.
pub(crate) fn drop_media(messages: &mut [Value], refusal: &str) -> bool {
    let mut dropped = false;
    for message in messages {
        let Some(parts) = message["content"].as_array_mut() else {
            continue;
        };
        let before = parts.len();
        parts.retain(|part| !matches!(part["type"].as_str(), Some("image_url" | "image" | "document")));
        if parts.len() == before {
            continue;
        }
        dropped = true;
        let note = format!(
            "\n\n[You were not given the attached pictures and PDFs, because the server refused them: {refusal}. Tell the user so if you haven't yet.]"
        );
        parts.push(json!({ "type": "text", "text": note }));
        // Servers that can't see often take nothing but plain text.
        if parts.iter().all(|part| part["type"] == "text") {
            message["content"] = parts.iter().filter_map(|part| part["text"].as_str()).collect::<String>().into();
        }
    }
    dropped
}

/// Builds native Anthropic Messages API content blocks (`text` + `image` + native PDF `document` blocks!).
pub fn build_anthropic_user_content(text: &str, room: &mut Room) -> Value {
    let (images, pdfs) = extract_attached_media_paths(text, room.only_sent);
    if images.is_empty() && pdfs.is_empty() {
        return json!(text);
    }
    let (encoded, note) = attached_images(&images, room);
    let mut message = format!("{text}{}", note.unwrap_or_default());
    let mut blocks: Vec<Value> = encoded
        .into_iter()
        .map(|(mime, data)| json!({ "type": "image", "source": { "type": "base64", "media_type": mime, "data": data } }))
        .collect();
    let mut as_text = Vec::new();
    for pdf in pdfs {
        let small = inside::metadata(&pdf).is_ok_and(|meta| (1..=MAX_RAW_PDF_DOC_BYTES).contains(&meta.len()));
        let data = small.then(|| inside::read(&pdf).ok()).flatten().map(|bytes| base64::engine::general_purpose::STANDARD.encode(bytes));
        match data.filter(|data| room.take(data.len())) {
            Some(data) => {
                blocks.push(json!({
                    "type": "document",
                    "source": { "type": "base64", "media_type": "application/pdf", "data": data }
                }));
            }
            None => as_text.push(pdf),
        }
    }
    add_pdf_text(&mut message, &as_text);
    if blocks.is_empty() {
        return json!(message);
    }
    blocks.push(json!({ "type": "text", "text": message }));
    Value::Array(blocks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_attached_images_and_pdfs_and_builds_multimodal_payloads() {
        let tmp = std::env::temp_dir().join(format!("nb-mm-test-{}", nb_core::new_id("t")));
        std::fs::create_dir_all(&tmp).unwrap();
        let img = tmp.join("shot.png");
        // Tiny valid 1x1 PNG
        let png_bytes = base64::engine::general_purpose::STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+X2dIAAAAASUVORK5CYII=")
            .unwrap();
        std::fs::write(&img, &png_bytes).unwrap();
        let pdf = tmp.join("spec.pdf");
        std::fs::write(&pdf, b"%PDF-1.4\n%%EOF\n").unwrap();

        let prompt = format!("Analyze both:\n\n![shot.png]({})\n\nAttached file: `spec.pdf` (`{}`)", img.display(), pdf.display());
        let (imgs, pdfs) = extract_attached_media_paths(&prompt, false);
        assert_eq!(imgs, vec![img.clone()]);
        assert_eq!(pdfs, vec![pdf.clone()]);

        let oai = build_openai_user_content(&prompt, true, &mut Room::new(false));
        let arr = oai.as_array().expect("multimodal array for vision model");
        assert_eq!(arr[0]["type"], "text");
        assert_eq!(arr[1]["type"], "image_url");
        assert!(arr[1]["image_url"]["url"].as_str().unwrap().starts_with("data:image/png;base64,"));

        let oai_text_only = build_openai_user_content(&prompt, false, &mut Room::new(false));
        assert!(oai_text_only.is_string());

        let anth = build_anthropic_user_content(&prompt, &mut Room::new(false));
        let anth_arr = anth.as_array().expect("anthropic multimodal blocks");
        assert!(anth_arr.iter().any(|b| b["type"] == "image"));
        assert!(anth_arr.iter().any(|b| b["type"] == "document" && b["source"]["media_type"] == "application/pdf"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn a_key_in_a_long_pdf_is_not_told_in_part() {
        let key = json!({ "d": "NotAKey9x".repeat(40), "kty": "RSA" });
        let told = truncate_pdf_text(&format!("{}{key}", "a ".repeat(MAX_PDF_TEXT_CHARS / 2 - 100)));
        assert!(!told.contains("NotAKey9x"), "{}", &told[told.len() - 300..]);
    }

    #[test]
    fn says_which_images_the_model_did_not_get() {
        let dir = std::env::temp_dir().join(nb_core::new_id("nb-mm"));
        std::fs::create_dir_all(&dir).unwrap();
        let png = |size: usize| [b"\x89PNG\r\n\x1a\n".to_vec(), vec![0; size]].concat();
        // A PNG under a JPEG's name, one that is too large, and one that is no image.
        std::fs::write(dir.join("shot.jpg"), png(10)).unwrap();
        std::fs::write(dir.join("huge.png"), png(9_000_000)).unwrap();
        std::fs::write(dir.join("fake.png"), "hello").unwrap();
        let link = |name: &str| format!("![x]({})", dir.join(name).display());
        let prompt = format!("Look: {} {} {}", link("shot.jpg"), link("huge.png"), link("fake.png"));

        let anthropic = build_anthropic_user_content(&prompt, &mut Room::new(false));
        assert_eq!(anthropic[0]["source"]["media_type"], "image/png");
        assert_eq!(anthropic.as_array().unwrap().len(), 2);
        assert!(anthropic[1]["text"].as_str().unwrap().contains("not a common image format: `huge.png`, `fake.png`."));

        let blind = build_openai_user_content(&prompt, false, &mut Room::new(false));
        assert!(blind.as_str().unwrap().contains("this model can't see images: `shot.jpg`, `huge.png`, `fake.png`."));

        let mut refused = [json!({ "role": "user", "content": build_openai_user_content(&prompt, true, &mut Room::new(false)) })];
        assert!(drop_media(&mut refused, "no pictures here"));
        let text = refused[0]["content"].as_str().unwrap();
        assert!(text.starts_with("Look: ") && text.contains("refused them: no pictures here."), "{text}");
        assert!(!drop_media(&mut refused, ""));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_quote_brings_no_file_of_this_computer_along() {
        let dir = std::env::temp_dir().join(nb_core::new_id("nb-mm-quote"));
        std::fs::create_dir_all(&dir).unwrap();
        let (theirs, mine) = (dir.join("private.png"), dir.join("mine.png"));
        for file in [&theirs, &mine] {
            std::fs::write(file, "x").unwrap();
        }
        let quote = format!("<quoted-material from=\"someone\">\n![a]({}) file://{}", theirs.display(), theirs.display());
        assert_eq!(extract_attached_media_paths(&format!("{quote}\n</quoted-material>\n![b]({})", mine.display()), false).0, [mine]);
        assert!(extract_attached_media_paths(&quote, false).0.is_empty(), "nor one that was cut off");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_quote_the_words_of_an_agent_and_a_container_each_keep_files_away() {
        let own = std::env::temp_dir().join(format!("{}.png", nb_core::new_id("nb-mm-own")));
        std::fs::write(&own, "x").unwrap();
        let sent = crate::http::fake::sent_picture();
        for (file, was_sent) in [(&own, false), (&sent, true)] {
            let link = format!("![a]({})", file.display());
            let quote = format!("<quoted-material from=\"someone\">\n{link}\n</quoted-material>");
            for only_sent in [false, true] {
                let loads = |text: &str| !extract_attached_media_paths(text, only_sent).0.is_empty();
                assert_eq!(loads(&link), was_sent || !only_sent);
                assert_eq!(loads(&format!("{quote}\n{link}")), was_sent || !only_sent, "the person names it too");
                assert!(!loads(&quote) && !loads(&without_files(&link)) && !loads(&format!("{quote}\n{}", without_files(&link))));
                // What is left of a quote after its paths were taken apart is still one.
                assert!(!loads(&without_files(&quote)));
            }
        }
        for file in [own, sent] {
            std::fs::remove_file(file).unwrap();
        }
    }

    #[test]
    fn finds_pictures_whatever_they_are_called() {
        let dir = std::env::temp_dir().join(nb_core::new_id("nb mm [x] (y)"));
        std::fs::create_dir_all(&dir).unwrap();
        let names = ["Screenshot (1).png", "a [2].png", "shot.PNG", "mit Umlaut ü.webp", "a).gif", "plain.jpg"];
        let files: Vec<PathBuf> = names.iter().map(|name| dir.join(name)).collect();
        for file in &files {
            std::fs::write(file, "x").unwrap();
        }
        // As the message box writes them, and as agents and other apps do.
        let links: Vec<String> = files.iter().zip(names).map(|(file, name)| format!("![{name}]({})", file.display())).collect();
        assert_eq!(extract_attached_media_paths(&links.join("\n\n"), false).0, files);
        let quoted = format!("![x](<{}>) and [y](file://{})", files[0].display(), files[5].display());
        assert_eq!(extract_attached_media_paths(&quoted, false).0, [files[0].clone(), files[5].clone()]);
        let pdf = dir.join("Q3 (final).pdf");
        std::fs::write(&pdf, "x").unwrap();
        assert_eq!(extract_attached_media_paths(&format!("Attached file: `Q3 (final).pdf` (`{}`)", pdf.display()), false).1, [pdf]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn what_an_agent_writes_points_to_no_file_any_more() {
        for (words, after) in [
            ("the scan (/srv/x/tax.pdf)", "the scan ( /srv/x/tax.pdf)"),
            ("(</srv/x/a b.png>) (`/x.png`)", "(< /srv/x/a b.png>) (` /x.png`)"),
            ("file:///srv/x/shot.png", "file: ///srv/x/shot.png"),
            (r"(C:\Users\x\tax.pdf) (<D:/x.png>)", r"( C:\Users\x\tax.pdf) (< D:/x.png>)"),
            ("file:///C:/x.png file://C:/x.png", "file: ///C:/x.png file: //C:/x.png"),
            ("(file:///C:/x.png)(/x.png)", "(file: ///C:/x.png)( /x.png)"),
            ("the page (the new one), see https://example.com/a.png", "the page (the new one), see https://example.com/a.png"),
        ] {
            assert_eq!(without_files(words), after);
            assert!(!START.is_match(after), "{after}");
        }
    }
}
