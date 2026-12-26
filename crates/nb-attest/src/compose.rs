//! The setup of a machine: a Docker Compose file and a few settings around it.

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

use crate::sha256;

/// A program, named by the hash of its content.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Image {
    /// Without a version and without the name of Docker's own registry, like on NEAR's list.
    pub name: String,
    /// `sha256:` and 64 hex digits.
    pub digest: String,
}

impl Image {
    pub fn pinned(text: &str) -> Result<Self> {
        let (name, hash) = text.split_once("@sha256:").with_context(|| format!("The program “{text}” isn’t named by its hash"))?;
        ensure!(crate::is_hash(hash) && !name.is_empty() && name.bytes().all(is_name), "The program “{text}” has an unusual name");
        let name =
            ["index.docker.io/", "registry-1.docker.io/", "docker.io/"].iter().find_map(|hub| name.strip_prefix(hub)).unwrap_or(name);
        let name = name.strip_prefix("library/").unwrap_or(name);
        // A colon in the last part starts the version. One before that belongs to the port of a registry.
        let name = name.rsplit_once(':').filter(|(_, version)| !version.contains('/')).map_or(name, |(name, _)| name);
        Ok(Self { name: name.to_owned(), digest: format!("sha256:{hash}") })
    }

    /// Whether this program loads others after the machine has started.
    pub fn loads_others(&self) -> bool {
        matches!(self.name.as_str(), "nearaidev/compose-manager" | "nearaidev/compose-manager-launcher")
    }
}

fn is_name(byte: u8) -> bool {
    matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-' | b'/' | b':')
}

pub struct App {
    pub compose: String,
    /// The settings that whoever runs the machine may fill in as they like.
    pub allowed_envs: BTreeSet<String>,
    all: Map<String, Value>,
}

impl App {
    pub fn read(text: &str) -> Result<Self> {
        #[derive(Deserialize)]
        struct Known {
            docker_compose_file: String,
            #[serde(default)]
            allowed_envs: BTreeSet<String>,
        }
        let Known { docker_compose_file: compose, allowed_envs } =
            serde_json::from_str(text).context("The machine’s setup can’t be read")?;
        Ok(Self { compose, allowed_envs, all: serde_json::from_str(text)? })
    }

    /// A hash of the setup without what differs from machine to machine: its name, labels and the hashes of programs, which
    /// are checked against NEAR's list. Intel's machines load the model's own Compose file later, so theirs is part of this.
    pub fn frame(&self, with_compose: bool) -> String {
        let mut frame = self.all.clone();
        frame.retain(|key, _| key != "name" && (with_compose || key != "docker_compose_file"));
        for value in frame.values_mut() {
            if let Value::String(text) = value {
                *text = text.lines().filter(|line| !is_label(line)).map(without_hashes).collect::<Vec<_>>().join("\n");
            }
        }
        frame.insert("allowed_envs".into(), json!(self.allowed_envs));
        let mut frame = Value::Object(frame);
        frame.sort_all_objects();
        hex::encode(sha256(frame.to_string()))
    }
}

/// Whether a line only gives the machine a name of its own.
fn is_label(line: &str) -> bool {
    let plain = |value: &str| value.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    ["- INSTANCE_LABEL=", "- REPLICA_STATE_HOST_ID="].iter().any(|label| line.trim_start().strip_prefix(label).is_some_and(plain))
}

fn without_hashes(line: &str) -> String {
    let mut parts = line.split("@sha256:");
    let first = parts.next().unwrap_or_default().to_owned();
    parts.fold(first, |line, part| {
        let rest = part.get(..64).filter(|hash| crate::is_hash(hash)).map_or(part, |hash| &part[hash.len()..]);
        format!("{line}@{rest}")
    })
}

/// Which parts of a Compose file matter.
pub enum Parts<'a> {
    /// All of them, and none may be put together on the machine.
    AllFixed,
    /// The ones that were started and those that they need, or all of them.
    Started(Option<&'a BTreeSet<&'a str>>),
}

pub struct Programs {
    pub images: BTreeSet<Image>,
    /// Whether the machine puts a program together from parts that the file doesn't fix, like a package from the internet.
    pub built: bool,
}

/// All programs in a Compose file. Every service must name its program by its hash, and nobody may be able to swap it.
pub fn programs(text: &str, allowed_envs: &BTreeSet<String>, parts: Parts) -> Result<Programs> {
    let file =
        yaml_serde::from_str(text).map_err(anyhow::Error::from).and_then(merged).context("The machine’s Compose file can’t be read")?;
    ensure!(file.get("include").is_none(), "The machine’s Compose file includes others");
    let services = file.get("services").and_then(|services| services.as_mapping()).context("The machine’s Compose file has no services")?;
    let (started, may_build) = match parts {
        Parts::AllFixed => (None, false),
        Parts::Started(names) => (names.map(|names| with_needed(names, services)).transpose()?, true),
    };
    let (mut images, mut built) = (BTreeSet::new(), false);
    for (name, service) in services {
        let name = name.as_str().context("A service has no name")?;
        for other in ["extends", "provider"] {
            ensure!(service.get(other).is_none(), "The service “{name}” uses “{other}”");
        }
        if let Some(build) = service.get("build") {
            ensure!(may_build, "The service “{name}” is put together on the machine");
            let runs = started.as_ref().is_none_or(|started| started.contains(name));
            // Docker first looks for a finished program with this name. A name without a slash can only come from Docker itself.
            let own_name = service.get("image").and_then(|image| image.as_str()).is_none_or(|image| !image.contains('/'));
            built |= runs && !(own_name && build.get("dockerfile_inline").and_then(|file| file.as_str()).is_some_and(is_fixed));
            continue;
        }
        let image =
            service.get("image").and_then(|image| image.as_str()).with_context(|| format!("The service “{name}” names no program"))?;
        images.insert(Image::pinned(fixed(image, allowed_envs)?)?);
    }
    // Also programs that are only named elsewhere, for example in a command.
    let text = without_comments(text);
    for (start, _) in text.match_indices("@sha256:") {
        let name = text[..start].bytes().rev().take_while(|byte| is_name(*byte)).count();
        let end = start + "@sha256:".len() + 64;
        images.insert(Image::pinned(
            text.get(start - name..end)
                .context("The machine’s Compose file names half a program")?
                .trim_start_matches(['-', ':', '.', '/']),
        )?);
    }
    ensure!(!images.is_empty(), "The machine’s Compose file has no programs");
    Ok(Programs { images, built })
}

/// Puts in what `<<` takes from elsewhere in the file. The YAML library only does that for one level and drops the others.
fn merged(value: yaml_serde::Value) -> Result<yaml_serde::Value> {
    use yaml_serde::{Mapping, Value};
    let map = match value {
        Value::Mapping(map) => map,
        Value::Sequence(list) => return Ok(Value::Sequence(list.into_iter().map(merged).collect::<Result<_>>()?)),
        Value::Tagged(_) => bail!("It has a tag"),
        plain => return Ok(plain),
    };
    let (mut own, mut others) = (Mapping::new(), Vec::new());
    for (key, value) in map {
        let value = merged(value)?;
        if key.as_str() != Some("<<") {
            own.insert(key, value);
        } else if let Value::Sequence(list) = value {
            others.extend(list);
        } else {
            others.push(value);
        }
    }
    for other in others {
        let Value::Mapping(other) = other else { bail!("It merges something that has no parts") };
        for (key, value) in other {
            own.entry(key).or_insert(value);
        }
    }
    Ok(Value::Mapping(own))
}

/// These services and all that Docker starts with them.
fn with_needed<'a>(names: &BTreeSet<&'a str>, services: &'a yaml_serde::Mapping) -> Result<BTreeSet<&'a str>> {
    let (mut left, mut all): (Vec<&str>, _) = (names.iter().copied().collect(), BTreeSet::new());
    while let Some(name) = left.pop() {
        if !all.insert(name) {
            continue;
        }
        let service = services.get(name).with_context(|| format!("The machine started “{name}”, which its Compose file doesn’t have"))?;
        match service.get("depends_on") {
            None => {}
            Some(yaml_serde::Value::Sequence(needed)) => left.extend(needed.iter().filter_map(|name| name.as_str())),
            Some(yaml_serde::Value::Mapping(needed)) => left.extend(needed.keys().filter_map(|name| name.as_str())),
            Some(_) => bail!("The service “{name}” needs something unknown"),
        }
    }
    Ok(all)
}

/// Whether a Dockerfile always gives the same program: it starts from one that is named by its hash and only adds text of
/// its own. That text is looked at like commands, which can only make the file look less fixed than it is.
fn is_fixed(dockerfile: &str) -> bool {
    let pinned = |line: &str| line.split([' ', '\t', '=']).any(|word| Image::pinned(word).is_ok());
    dockerfile.lines().map(str::trim).all(|line| {
        let mut words = line.split_ascii_whitespace();
        match words.next().unwrap_or_default().to_ascii_uppercase().as_str() {
            "FROM" => pinned(line),
            "RUN" | "ADD" | "ONBUILD" => false,
            "COPY" => words.next().is_some_and(|from| from.starts_with("<<")),
            // The first line can name the program that reads the others.
            _ => !line.strip_prefix('#').is_some_and(|line| line.trim_start().to_ascii_lowercase().starts_with("syntax")) || pinned(line),
        }
    })
}

/// NEAR's rule for what is a comment: from a `#` at the start or after white space to the end of the line. NEAR doesn't list
/// programs that are only named there.
fn without_comments(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let (mut before, mut comment) = ('\n', false);
    for char in text.chars() {
        comment = !matches!(char, '\r' | '\n') && (comment || char == '#' && matches!(before, ' ' | '\t' | '\r' | '\n'));
        if !comment {
            kept.push(char);
        }
        before = char;
    }
    kept
}

/// The program in `${SETTING:-program}`, as long as nobody may fill in the setting.
fn fixed<'a>(image: &'a str, allowed_envs: &BTreeSet<String>) -> Result<&'a str> {
    let Some(inner) = image.strip_prefix("${") else { return Ok(image) };
    let Some((setting, default)) = inner.strip_suffix('}').and_then(|inner| inner.split_once('-')) else {
        bail!("The program “{image}” isn’t fixed")
    };
    let setting = setting.strip_suffix(':').unwrap_or(setting);
    ensure!(setting.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'), "The program “{image}” isn’t fixed");
    ensure!(!allowed_envs.contains(setting), "Whoever runs the machine can swap the program “{image}”");
    Ok(default)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "4b7ce07002c69e8f3d704a9c5d6fd3053be500b7f1c69fc0d80990c2ad8dd412";

    fn found(text: &str, envs: &[&str]) -> Result<Vec<String>> {
        let text = text.replace("HASH", &format!("@sha256:{HASH}"));
        Ok(programs(&text, &envs.iter().map(|name| name.to_string()).collect(), Parts::AllFixed)?
            .images
            .into_iter()
            .map(|image| image.name)
            .collect())
    }

    #[test]
    fn names_are_written_as_on_the_list() {
        for (text, name) in [
            ("alpine", "alpine"),
            ("alpine:3.20", "alpine"),
            ("docker.io/library/alpine:3.20", "alpine"),
            ("docker.io/nearaidev/vllm", "nearaidev/vllm"),
            ("ghcr.io/astral-sh/uv:0.9", "ghcr.io/astral-sh/uv"),
            ("localhost:5000/vllm", "localhost:5000/vllm"),
        ] {
            assert_eq!(
                Image::pinned(&format!("{text}@sha256:{HASH}")).unwrap(),
                Image { name: name.into(), digest: format!("sha256:{HASH}") }
            );
        }
        for text in ["alpine", "alpine:3.20", "alpine@sha256:123", "@sha256:HASH", "al pine@sha256:HASH", "alpine@sha256:HASH1"] {
            assert!(Image::pinned(&text.replace("HASH", HASH)).is_err(), "{text}");
        }
    }

    #[test]
    fn every_service_needs_a_fixed_program() {
        assert_eq!(found("services: { a: { image: xHASH }, b: { image: '${B:-yHASH}' } }", &["A"]).unwrap(), ["x", "y"]);
        assert_eq!(
            found("x: &x { image: xHASH }\ny: &y { image: yHASH, <<: *x }\nservices: { a: { <<: *x }, b: { <<: [*y, *x] } }", &[]).unwrap(),
            ["x", "y"]
        );
        // Also what a command names.
        assert_eq!(found("services: { a: { image: xHASH, command: 'run docker.io/yHASH now' } }", &[]).unwrap(), ["x", "y"]);
        for (text, envs) in [
            ("services: { a: { image: x } }", vec![]),
            ("services: { a: { image: xHASH }, b: { image: 'y:latest' } }", vec![]),
            ("services: { a: { image: xHASH }, b: { command: ls } }", vec![]),
            ("services: { a: { image: xHASH, build: . } }", vec![]),
            ("services: { a: { image: xHASH, extends: { file: 'https://example.com/a.yaml', service: b } } }", vec![]),
            ("services: { a: { image: xHASH, provider: { type: x } } }", vec![]),
            // Merged over two levels, also where another part comes first.
            ("x: &x { build: . }\ny: &y { <<: *x }\nservices: { a: { <<: *y, image: xHASH } }", vec![]),
            ("x: &x { build: . }\ny: &y { <<: *x }\nz: &z { <<: { a: b } }\nservices: { a: { <<: [*z, *y], image: xHASH } }", vec![]),
            ("services: { a: { <<: b, image: xHASH } }", vec![]),
            ("services: { a: !b { image: xHASH } }", vec![]),
            ("include: ['https://example.com/a.yaml']\nservices: { a: { image: xHASH } }", vec![]),
            ("services: { a: { image: '${A:-xHASH}' } }", vec!["A"]),
            ("services: { a: { image: '${A}' } }", vec![]),
            ("services: { a: { image: xHASH, command: 'run y@sha256:12' } }", vec![]),
            ("services: {}", vec![]),
            ("a: [", vec![]),
        ] {
            assert!(found(text, &envs).is_err(), "{text}");
        }
    }

    #[test]
    fn a_program_that_the_machine_builds_is_told_when_it_runs() {
        let fixed = "FROM xHASH\nCOPY <<'EOF' /a.py\nprint(1)\nEOF\nCMD python /a.py";
        let file = |dockerfile: &str, extra: &str| {
            let lines = dockerfile.replace('\n', "\n        ");
            format!("services:\n  a:\n    image: xHASH\n    depends_on: {{ b: {{ condition: service_started }} }}\n  b:\n    image: xHASH\n    depends_on: [c]\n  c:{extra}\n    build:\n      dockerfile_inline: |\n        {lines}\n  d:\n    image: xHASH\n").replace("HASH", &format!("@sha256:{HASH}"))
        };
        let built = |text: &str, started: Option<&[&str]>| {
            let started = started.map(|names| names.iter().copied().collect::<BTreeSet<_>>());
            programs(text, &BTreeSet::new(), Parts::Started(started.as_ref())).map(|programs| programs.built)
        };
        assert!(!built(&file(fixed, ""), None).unwrap());
        for open in [
            fixed.replace("HASH", ":1"),
            fixed.replace("CMD", "RUN"),
            fixed.replace("COPY <<'EOF' /a.py", "ADD https://example.com/a.py /a.py"),
            fixed.replace("COPY <<'EOF' /a.py", "COPY a.py /a.py"),
            fixed.replace("COPY <<'EOF' /a.py", "COPY --from=evil /a.py /a.py"),
            format!("# syntax=docker/dockerfile:1\n{fixed}"),
            format!("#Syntax = docker/dockerfile:1\n{fixed}"),
        ] {
            let text = file(&open, "");
            assert!(built(&text, None).unwrap() && built(&text, Some(&["a"])).unwrap() && built(&text, Some(&["c"])).unwrap(), "{open}");
            // It isn't needed by this one.
            assert!(!built(&text, Some(&["d"])).unwrap());
        }
        assert!(!built(&file(&format!("# syntax=docker/dockerfile:1HASH\n{fixed}"), ""), None).unwrap());
        // Docker might find a finished program with this name, which belongs to somebody.
        assert!(built(&file(fixed, "\n    image: someone/c"), None).unwrap() && !built(&file(fixed, "\n    image: c"), None).unwrap());
        assert!(built(&file(fixed, ""), Some(&["e"])).is_err());
        assert!(
            built("services: { a: { image: xHASH }, b: { build: . } }".replace("HASH", &format!("@sha256:{HASH}")).as_str(), None).unwrap()
        );
    }

    #[test]
    fn programs_in_comments_do_not_run() {
        assert_eq!(found("services: { a: { image: xHASH } } # was yHASH", &[]).unwrap(), ["x"]);
        assert_eq!(found("#yHASH\nservices:\n  a:\n    image: xHASH\n    command: a#zHASH\n", &[]).unwrap(), ["x", "z"]);
    }

    #[test]
    fn the_frame_ignores_only_what_differs_between_machines() {
        let app = |compose: &str, script: &str| {
            App::read(
                &json!({ "name": "a", "docker_compose_file": compose, "pre_launch_script": script, "allowed_envs": ["B", "A"] })
                    .to_string(),
            )
            .unwrap()
        };
        let other = HASH.replace('4', "5");
        let one = app(&format!("a:\n  - INSTANCE_LABEL=one\n  image: x@sha256:{HASH}\n"), "echo").frame(true);
        assert_eq!(one, app(&format!("a:\n  - INSTANCE_LABEL=two\n  image: x@sha256:{other}\n"), "echo").frame(true));
        assert_ne!(one, app(&format!("a:\n  - INSTANCE_LABEL=one\n  image: y@sha256:{HASH}\n"), "echo").frame(true));
        assert_ne!(one, app(&format!("a:\n  - INSTANCE_LABEL=one\n  image: x@sha256:{HASH}\n  user: root\n"), "echo").frame(true));
        assert_ne!(one, app(&format!("a:\n  - INSTANCE_LABEL=one\n  image: x@sha256:{HASH}\n"), "echo 2").frame(true));
        // A machine's label can't hide anything behind it.
        assert_ne!(one, app(&format!("a:\n  - INSTANCE_LABEL=one\n  - LOG=1\n  image: x@sha256:{HASH}\n"), "echo").frame(true));
        assert_ne!(one, app(&format!("a:\n  - INSTANCE_LABEL=one; curl example.com\n  image: x@sha256:{HASH}\n"), "echo").frame(true));
        assert_ne!(one, app(&format!("a:\n  - INSTANCE_LABEL=one\n  image: x@sha256:{HASH} evil\n"), "echo").frame(true));
    }
}
