//! Puts encoded pictures into a WebM file, which browsers, chats and code hosts play.

use base64::Engine as _;
use serde::Deserialize;

#[derive(Deserialize)]
enum Codec {
    #[serde(rename = "vp8")]
    Vp8,
    #[serde(rename = "vp09.00.40.08")]
    Vp9,
}

/// What the studio gives back at the end (`browser_studio.html`).
#[derive(Deserialize)]
pub(crate) struct Film {
    codec: Codec,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) chunks: Vec<Chunk>,
}

#[derive(Deserialize)]
pub(crate) struct Chunk {
    /// Milliseconds from the start.
    pub(crate) at: u64,
    /// A player can start here.
    pub(crate) key: bool,
    #[serde(deserialize_with = "from_base64")]
    pub(crate) data: Vec<u8>,
}

fn from_base64<'de, D: serde::Deserializer<'de>>(text: D) -> Result<Vec<u8>, D::Error> {
    let text = String::deserialize(text)?;
    let picture = text.strip_prefix("data:image/webp;base64,");
    let bytes = base64::engine::general_purpose::STANDARD.decode(picture.unwrap_or(&text)).map_err(serde::de::Error::custom)?;
    if picture.is_some() {
        return vp8_picture(&bytes).map_err(serde::de::Error::custom);
    }
    Ok(bytes)
}

/// A lossy WebP of an opaque canvas contains one VP8 keyframe. The browser can give us lossless WebP instead.
fn vp8_picture(bytes: &[u8]) -> anyhow::Result<Vec<u8>> {
    use anyhow::{Context, ensure};
    let image = webp::Decoder::new(bytes).decode().context("invalid recording frame")?;
    let encoder = webp::Encoder::new(&image, image.layout(), image.width(), image.height());
    let mut config = webp::WebPConfig::new().map_err(|_| anyhow::anyhow!("cannot start VP8 encoder"))?;
    config.method = 0;
    config.quality = 75.0;
    let encoded = encoder.encode_advanced(&config).map_err(|e| anyhow::anyhow!("cannot encode recording frame: {e:?}"))?;
    ensure!(encoded.get(8..16) == Some(b"WEBPVP8 "), "expected an opaque VP8 frame");
    let size = u32::from_le_bytes(encoded[16..20].try_into()?) as usize;
    Ok(encoded.get(20..20 + size).context("incomplete VP8 frame")?.to_vec())
}

/// An element of the format: its name, its length, what it holds.
fn element(name: u32, content: &[u8]) -> Vec<u8> {
    let name = name.to_be_bytes();
    let mut out = name[name.iter().position(|byte| *byte != 0).unwrap_or(3)..].to_vec();
    out.extend((content.len() as u64 | 1 << 56).to_be_bytes());
    out.extend(content);
    out
}

fn number(name: u32, value: u64) -> Vec<u8> {
    element(name, &value.to_be_bytes())
}

fn all(name: u32, parts: &[Vec<u8>]) -> Vec<u8> {
    element(name, &parts.concat())
}

pub(crate) fn webm(film: &Film) -> Vec<u8> {
    let end = film.chunks.last().map_or(0, |chunk| chunk.at);
    let head = all(
        0x1A45_DFA3,
        &[
            number(0x4286, 1),
            number(0x42F7, 1),
            number(0x42F2, 4),
            number(0x42F3, 8),
            element(0x4282, b"webm"),
            number(0x4287, 4),
            number(0x4285, 2),
        ],
    );
    let about = all(
        0x1549_A966,
        &[
            number(0x2A_D7B1, 1_000_000),
            element(0x4489, &(end as f64).to_be_bytes()),
            element(0x4D80, b"NB Code"),
            element(0x5741, b"NB Code"),
        ],
    );
    let picture = all(0xE0, &[number(0xB0, film.width.into()), number(0xBA, film.height.into())]);
    let codec = match film.codec {
        Codec::Vp8 => b"V_VP8",
        Codec::Vp9 => b"V_VP9",
    };
    let track = all(0x1654_AE6B, &[all(0xAE, &[number(0xD7, 1), number(0x73C5, 1), number(0x83, 1), element(0x86, codec), picture])]);

    // One part for each picture that a player can start at.
    let mut parts: Vec<(u64, Vec<u8>)> = Vec::new();
    for chunk in &film.chunks {
        if chunk.key || parts.is_empty() {
            parts.push((chunk.at, number(0xE7, chunk.at)));
        }
        let (from, part) = parts.last_mut().expect("a part");
        let mut block = vec![0x81];
        block.extend(i16::try_from(chunk.at - *from).unwrap_or(i16::MAX).to_be_bytes());
        block.push(if chunk.key { 0x80 } else { 0 });
        block.extend(&chunk.data);
        part.extend(element(0xA3, &block));
    }
    let clusters: Vec<Vec<u8>> = parts.iter().map(|(_, part)| element(0x1F43_B675, part)).collect();
    // The list of where they are comes first, so its own length counts too. It doesn't change with the numbers in it.
    let list = |before: usize| {
        let mut position = before;
        let entries = parts.iter().zip(&clusters).map(|((at, _), cluster)| {
            let entry = all(0xBB, &[number(0xB3, *at), all(0xB7, &[number(0xF7, 1), number(0xF1, position as u64)])]);
            position += cluster.len();
            entry
        });
        all(0x1C53_BB6B, &entries.collect::<Vec<_>>())
    };
    let before = about.len() + track.len() + list(0).len();
    let mut content = [about, track, list(before)].concat();
    content.extend(clusters.concat());
    [head, element(0x1853_8067, &content)].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The elements in here, by name.
    fn read(mut bytes: &[u8]) -> Vec<(u32, &[u8])> {
        let mut found = Vec::new();
        while !bytes.is_empty() {
            let long = bytes[0].leading_zeros() as usize + 1;
            let name = bytes[..long].iter().fold(0, |name, byte| name << 8 | u32::from(*byte));
            let length = (u64::from_be_bytes(bytes[long..long + 8].try_into().unwrap()) & !(1 << 56)) as usize;
            found.push((name, &bytes[long + 8..long + 8 + length]));
            bytes = &bytes[long + 8 + length..];
        }
        found
    }

    #[test]
    fn a_canvas_without_webcodecs_gives_a_vp8_keyframe() {
        let picture = webp::Encoder::from_rgb(&[128; 12 * 14 * 3], 12, 14).encode_lossless();
        let data = format!("data:image/webp;base64,{}", base64::engine::general_purpose::STANDARD.encode(&picture[..]));
        let chunk: Chunk = serde_json::from_value(serde_json::json!({"at":80, "key":true, "data":data})).unwrap();
        assert_eq!(chunk.data[0] & 1, 0);
        assert_eq!(&chunk.data[3..10], &[0x9d, 0x01, 0x2a, 12, 0, 14, 0]);
        assert!(vp8_picture(b"broken").is_err());
    }

    #[test]
    fn track_names_the_codec_selected_by_the_studio() {
        for (codec, name) in [("vp8", b"V_VP8"), ("vp09.00.40.08", b"V_VP9")] {
            let film = serde_json::from_value(serde_json::json!({"width":800, "height":600, "codec":codec, "chunks":[]})).unwrap();
            let file = webm(&film);
            let track = read(read(read(&file)[1].1)[1].1)[0].1;
            assert!(read(track).contains(&(0x86, &name[..])));
        }
    }

    #[test]
    fn a_player_finds_every_part_of_a_video() {
        let chunk = |at, key| Chunk { at, key, data: vec![at as u8; 5] };
        let file = webm(&Film {
            codec: Codec::Vp9,
            width: 390,
            height: 844,
            chunks: vec![chunk(0, true), chunk(80, false), chunk(4000, true), chunk(4080, false)],
        });
        let top = read(&file);
        assert_eq!(top.iter().map(|(name, _)| *name).collect::<Vec<_>>(), [0x1A45_DFA3, 0x1853_8067]);
        let content = top[1].1;
        let parts = read(content);
        let duration =
            read(parts[0].1).iter().find(|(name, _)| *name == 0x4489).map(|(_, value)| f64::from_be_bytes((*value).try_into().unwrap()));
        assert_eq!(duration, Some(4080.0));
        let entries = read(parts[2].1);
        assert_eq!(entries.len(), 2);
        for (nth, (_, entry)) in entries.iter().enumerate() {
            let place = read(read(entry)[1].1)[1].1;
            let position = u64::from_be_bytes(place.try_into().unwrap()) as usize;
            let cluster = read(&content[position..]);
            assert_eq!(cluster[0].0, 0x1F43_B675);
            let blocks = read(cluster[0].1);
            assert_eq!(blocks[0].1, (nth as u64 * 4000).to_be_bytes());
            assert_eq!(blocks[2].1[..4], [0x81, 0, 80, 0], "the second picture of a part, 80 ms later");
        }
    }
}
