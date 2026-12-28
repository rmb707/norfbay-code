//! The screen of a virtual display. Xvfb keeps it in a file, so looking at it needs no program and no access to the display.

use anyhow::{Context, Result, ensure};
use std::io::Write;
use std::path::Path;

pub struct Screen {
    width: usize,
    height: usize,
    /// Four bytes each: blue, green, red and an unused one.
    pixels: Vec<u8>,
}

impl PartialEq for Screen {
    fn eq(&self, other: &Self) -> bool {
        self.width == other.width && self.pixels == other.pixels
    }
}

impl Screen {
    pub fn read(file: &Path) -> Result<Self> {
        Self::parse(std::fs::read(file).context("The screen can't be read")?)
    }

    #[cfg(test)]
    pub fn empty((width, height): (u32, u32)) -> Self {
        let (width, height) = (width as usize, height as usize);
        Self { width, height, pixels: vec![0; width * height * 4] }
    }

    /// The X Window Dump format: a header of 25 numbers and a name, a list of colors of 12 bytes each, then the rows.
    fn parse(mut file: Vec<u8>) -> Result<Self> {
        ensure!(file.len() >= 100, "The screen is cut off");
        let number = |at: usize| u32::from_be_bytes([file[at * 4], file[at * 4 + 1], file[at * 4 + 2], file[at * 4 + 3]]) as usize;
        let (header, version, format, colors) = (number(0), number(1), number(2), number(19));
        let (width, height, bits, row) = (number(4), number(5), number(11), number(12));
        let (little_endian, red, green, blue) = (number(7) == 0, number(14), number(15), number(16));
        ensure!(
            (version, format, bits, little_endian, red, green, blue) == (7, 2, 32, true, 0xff0000, 0xff00, 0xff),
            "The screen has a format that NB Code doesn't know"
        );
        ensure!((1..=16_384).contains(&width) && (1..=16_384).contains(&height) && row == width * 4, "The screen has an unknown size");
        let start = colors.checked_mul(12).and_then(|colors| colors.checked_add(header)).context("The screen is damaged")?;
        ensure!(file.len().checked_sub(start) == Some(row * height), "The screen is cut off");
        Ok(Self { width, height, pixels: file.split_off(start) })
    }

    pub fn png(&self) -> Result<Vec<u8>> {
        let row = self.width * 3;
        let mut lines = Vec::with_capacity((row + 1) * self.height);
        let mut above = vec![0; row];
        for pixels in self.pixels.chunks_exact(self.width * 4) {
            // Each byte as the difference to the one above it, because most of a window repeats downwards.
            lines.push(2);
            for (color, above) in pixels.as_chunks::<4>().0.iter().flat_map(|pixel| [pixel[2], pixel[1], pixel[0]]).zip(&mut above) {
                lines.push(color.wrapping_sub(std::mem::replace(above, color)));
            }
        }
        let mut packed = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        packed.write_all(&lines)?;

        let mut head = Vec::from((self.width as u32).to_be_bytes());
        head.extend((self.height as u32).to_be_bytes());
        // Eight bits for each of three colors.
        head.extend([8, 2, 0, 0, 0]);
        let mut png = Vec::from(b"\x89PNG\r\n\x1a\n");
        for (name, data) in [(b"IHDR", head), (b"IDAT", packed.finish()?), (b"IEND", Vec::new())] {
            let mut sum = flate2::Crc::new();
            sum.update(name);
            sum.update(&data);
            png.extend((data.len() as u32).to_be_bytes());
            png.extend(name);
            png.extend(data);
            png.extend(sum.sum().to_be_bytes());
        }
        Ok(png)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn dump(width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
        let mut numbers = [0u32; 25];
        numbers[..8].copy_from_slice(&[104, 7, 2, 24, width, height, 0, 0]);
        numbers[11..20].copy_from_slice(&[32, width * 4, 4, 0xff0000, 0xff00, 0xff, 8, 1, 1]);
        let mut file: Vec<u8> = numbers.iter().flat_map(|number| number.to_be_bytes()).collect();
        file.extend(b"scr\0");
        file.extend([0; 12]);
        file.extend(pixels);
        file
    }

    #[test]
    fn a_screen_becomes_a_picture_with_the_same_colors() {
        // Red and green above blue and white.
        let pixels = [[0, 0, 255, 0], [0, 255, 0, 0], [255, 0, 0, 0], [255, 255, 255, 0]].concat();
        let png = Screen::parse(dump(2, 2, &pixels)).unwrap().png().unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[12..29], b"IHDR\0\0\0\x02\0\0\0\x02\x08\x02\0\0\0");
        let length = u32::from_be_bytes(png[33..37].try_into().unwrap()) as usize;
        assert_eq!(&png[37..41], b"IDAT");
        let mut lines = Vec::new();
        flate2::read::ZlibDecoder::new(&png[41..41 + length]).read_to_end(&mut lines).unwrap();
        // The second row says how it differs from the first.
        assert_eq!(lines, [2, 255, 0, 0, 0, 255, 0, 2, 1, 0, 255, 255, 0, 255]);
        assert!(png.ends_with(b"IEND\xae\x42\x60\x82"));
    }

    #[test]
    fn a_damaged_screen_is_refused() {
        let whole = dump(2, 1, &[0; 8]);
        assert!(Screen::parse(whole.clone()).is_ok());
        assert!(Screen::parse(whole[..whole.len() - 1].to_vec()).is_err(), "cut off");
        assert!(Screen::parse(vec![0; 40]).is_err());
        let changed = |at: usize, number: u32| {
            let mut file = whole.clone();
            file[at * 4..at * 4 + 4].copy_from_slice(&number.to_be_bytes());
            Screen::parse(file)
        };
        assert!(changed(11, 8).is_err(), "another number of colors");
        assert!(changed(19, u32::MAX).is_err(), "a list of colors longer than the file");
        assert!(changed(4, u32::MAX).is_err());
    }
}
