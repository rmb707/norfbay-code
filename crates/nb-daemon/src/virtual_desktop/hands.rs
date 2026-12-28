//! The mouse and the keyboard of a virtual display: the few messages of the X11 protocol that this takes.
//!
//! The usual tool for it, `xdotool`, lends a letter that the keyboard doesn't have a spare key and takes that back at once.
//! A program that looks a moment later gets nothing. Here such a letter keeps its key, until all spare ones are used.

use super::input::Step;
use anyhow::{Context, Result, bail, ensure};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

const ANSWERS_WITHIN: Duration = Duration::from_secs(5);
const SHIFT: u32 = 0xffe1;

/// What the display is told to pretend.
#[derive(Clone, Copy)]
enum Fake {
    KeyDown = 2,
    KeyUp = 3,
    ButtonDown = 4,
    ButtonUp = 5,
    Move = 6,
}

trait Wire: Read + Write + Send {}
impl<T: Read + Write + Send> Wire for T {}

pub struct Hands {
    wire: Box<dyn Wire>,
    /// The number of the extension that pretends.
    fakes: u8,
    /// The first key and what each one types, without and with Shift.
    first: u8,
    keys: Vec<[u32; 2]>,
    /// Keys that type nothing, or a letter that was put there. The one used longest ago comes first.
    spare: VecDeque<u8>,
    /// Buttons that are pressed.
    down: Vec<u8>,
}

#[cfg(target_os = "linux")]
fn connect(sockets: &Path) -> Result<Box<dyn Wire>> {
    use std::os::fd::AsRawFd;
    // The address of a socket may only have about a hundred letters, and this folder can be deep.
    let folder = std::fs::File::open(sockets)?;
    let wire = std::os::unix::net::UnixStream::connect(format!("/proc/self/fd/{}/X0", folder.as_raw_fd()))?;
    wire.set_read_timeout(Some(ANSWERS_WITHIN))?;
    wire.set_write_timeout(Some(ANSWERS_WITHIN))?;
    Ok(Box::new(wire))
}

#[cfg(not(target_os = "linux"))]
fn connect(_: &Path) -> Result<Box<dyn Wire>> {
    bail!("There are no virtual displays on this system, which would have answered in {ANSWERS_WITHIN:?}")
}

fn number(bytes: &[u8], at: usize) -> usize {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize
}

impl Hands {
    /// The display whose socket is in this folder.
    pub fn of(sockets: &Path) -> Result<Self> {
        Self::over(connect(sockets).context("The virtual display doesn't answer")?)
    }

    fn over(mut wire: Box<dyn Wire>) -> Result<Self> {
        // Little-endian, version 11, and no password: only this user gets to the socket.
        wire.write_all(&[b'l', 0, 11, 0, 0, 0, 0, 0, 0, 0, 0, 0])?;
        let mut head = [0; 8];
        wire.read_exact(&mut head)?;
        let mut display = vec![0; u16::from_le_bytes([head[6], head[7]]) as usize * 4];
        wire.read_exact(&mut display)?;
        ensure!(head[0] == 1 && display.len() >= 32, "The virtual display refused the connection");
        let (first, last) = (display[26], display[27]);
        ensure!(first >= 8 && last > first, "The virtual display has no keyboard");

        let mut hands = Self { wire, fakes: 0, first, keys: Vec::new(), spare: VecDeque::new(), down: Vec::new() };
        let extension = hands.ask(&[98, 0, 4, 0, 5, 0, 0, 0, b'X', b'T', b'E', b'S', b'T', 0, 0, 0])?;
        ensure!(extension[8] == 1, "The virtual display takes no mouse and keys");
        hands.fakes = extension[9];
        let keys = hands.ask(&[101, 0, 2, 0, first, last - first + 1, 0, 0])?;
        let each = keys[1] as usize;
        ensure!(each >= 1 && keys.len() >= 32 + (last - first + 1) as usize * each * 4, "The virtual display has no keyboard");
        for (key, symbols) in (first..=last).zip(keys[32..].chunks_exact(each * 4)) {
            let types = [0, 1].map(|with_shift| if with_shift < each { number(symbols, with_shift * 4) as u32 } else { 0 });
            hands.keys.push(types);
            if symbols.iter().all(|byte| *byte == 0) {
                hands.spare.push_back(key);
            }
        }
        ensure!(!hands.spare.is_empty(), "The keyboard of the virtual display has no spare key");
        Ok(hands)
    }

    /// Asks something and returns the answer. News that comes in between is of no interest here.
    fn ask(&mut self, question: &[u8]) -> Result<Vec<u8>> {
        self.wire.write_all(question)?;
        loop {
            let mut answer = vec![0; 32];
            self.wire.read_exact(&mut answer)?;
            match answer[0] {
                0 => bail!("The virtual display refused something (error {}, request {})", answer[1], answer[10]),
                1 => {
                    let more = number(&answer, 4) * 4;
                    answer.resize(32 + more, 0);
                    self.wire.read_exact(&mut answer[32..])?;
                    return Ok(answer);
                }
                _ => {}
            }
        }
    }

    fn fake(&mut self, what: Fake, detail: u8, (x, y): (u16, u16)) -> Result<()> {
        let mut message = [0; 36];
        message[..6].copy_from_slice(&[self.fakes, 2, 9, 0, what as u8, detail]);
        message[24..26].copy_from_slice(&x.to_le_bytes());
        message[26..28].copy_from_slice(&y.to_le_bytes());
        Ok(self.wire.write_all(&message)?)
    }

    /// The key that types this, and whether Shift belongs to it.
    fn key(&mut self, symbol: u32) -> Result<(u8, bool)> {
        for with_shift in [false, true] {
            if let Some(at) = self.keys.iter().position(|types| types[with_shift as usize] == symbol) {
                let key = self.first + at as u8;
                // One that was lent is used again, so others go first.
                if let Some(at) = self.spare.iter().position(|spare| *spare == key) {
                    self.spare.remove(at);
                    self.spare.push_back(key);
                }
                return Ok((key, with_shift));
            }
        }
        let key = self.spare.pop_front().context("The keyboard has no spare key")?;
        self.spare.push_back(key);
        self.keys[(key - self.first) as usize] = [symbol, symbol];
        let mut message = vec![100, 1, 4, 0, key, 2, 0, 0];
        message.extend([symbol.to_le_bytes(); 2].concat());
        self.wire.write_all(&message)?;
        Ok((key, false))
    }

    fn press(&mut self, symbol: u32, held: &[u32]) -> Result<()> {
        let (key, needs_shift) = self.key(symbol)?;
        let mut held: Vec<u8> = held.iter().map(|held| Ok(self.key(*held)?.0)).collect::<Result<_>>()?;
        let shift = self.key(SHIFT)?.0;
        if needs_shift && !held.contains(&shift) {
            held.push(shift);
        }
        for down in held.iter().chain([&key]) {
            self.fake(Fake::KeyDown, *down, (0, 0))?;
        }
        for up in [&key].into_iter().chain(held.iter().rev()) {
            self.fake(Fake::KeyUp, *up, (0, 0))?;
        }
        Ok(())
    }

    /// Returns once the display has done it.
    pub fn does(&mut self, step: &Step) -> Result<()> {
        self.tell(step).and_then(|()| self.ask(&[43, 0, 1, 0])).context("The mouse and keyboard stopped working")?;
        Ok(())
    }

    fn tell(&mut self, step: &Step) -> Result<()> {
        match step {
            Step::Go(x, y) => self.fake(Fake::Move, 0, (*x, *y)),
            Step::Down(button) => {
                self.down.push(*button);
                self.fake(Fake::ButtonDown, *button, (0, 0))
            }
            Step::Up(button) => {
                self.down.retain(|down| down != button);
                self.fake(Fake::ButtonUp, *button, (0, 0))
            }
            Step::Press { symbol, held } => self.press(*symbol, held),
            Step::Type(symbols) => symbols.iter().try_for_each(|symbol| self.press(*symbol, &[])),
        }
    }

    /// Lets go of every button.
    pub fn let_go(&mut self) -> Result<()> {
        std::mem::take(&mut self.down).into_iter().try_for_each(|button| self.does(&Step::Up(button)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// A display with the keys `a` (with Shift `A`), Shift and two spare ones. It keeps what it is told.
    struct Stand {
        answers: VecDeque<u8>,
        told: Arc<Mutex<Vec<u8>>>,
    }

    impl Read for Stand {
        fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
            self.answers.read(into)
        }
    }

    impl Write for Stand {
        fn write(&mut self, told: &[u8]) -> std::io::Result<usize> {
            self.told.lock().unwrap().extend(told);
            Ok(told.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn display(answers_later: Vec<u8>) -> (Result<Hands>, Arc<Mutex<Vec<u8>>>) {
        let mut answers = vec![1, 0, 11, 0, 0, 0, 8, 0];
        let mut about = [0; 32];
        (about[26], about[27]) = (8, 11);
        answers.extend(about);
        let reply = |second: u8, words: u8, rest: &[u8]| {
            let mut reply = vec![0; 32];
            (reply[0], reply[1], reply[4]) = (1, second, words);
            reply[8..8 + rest.len()].copy_from_slice(rest);
            reply
        };
        answers.extend(reply(0, 0, &[1, 132]));
        answers.extend(reply(2, 8, &[]));
        answers.extend([0x61, 0x41, SHIFT, 0, 0, 0, 0, 0].iter().flat_map(|symbol: &u32| symbol.to_le_bytes()));
        answers.extend(answers_later);
        let told = Arc::new(Mutex::new(Vec::new()));
        let hands = Hands::over(Box::new(Stand { answers: answers.into(), told: told.clone() }));
        told.lock().unwrap().clear();
        (hands, told)
    }

    /// The keys that went down and up.
    fn keys(told: &Mutex<Vec<u8>>) -> Vec<(u8, u8)> {
        let told = std::mem::take(&mut *told.lock().unwrap());
        told.as_chunks::<36>().0.iter().map(|message| (message[4], message[5])).collect()
    }

    #[test]
    fn letters_come_with_the_shift_they_need() {
        let (hands, told) = display(Vec::new());
        let mut hands = hands.unwrap();
        hands.press(0x61, &[]).unwrap();
        assert_eq!(keys(&told), [(2, 8), (3, 8)]);
        hands.press(0x41, &[]).unwrap();
        assert_eq!(keys(&told), [(2, 9), (2, 8), (3, 8), (3, 9)]);
        hands.press(0x41, &[SHIFT]).unwrap();
        assert_eq!(keys(&told).len(), 4, "Shift goes down once");
    }

    #[test]
    fn a_letter_that_the_keyboard_lacks_keeps_its_key() {
        let (hands, _) = display(Vec::new());
        let mut hands = hands.unwrap();
        let mut key = |symbol| hands.key(symbol).unwrap().0;
        assert_eq!([key(0xeb), key(0x0100_4e16), key(0xeb)], [10, 11, 10]);
        assert_eq!([key(0xe9), key(0xeb)], [11, 10], "the one used longest ago makes room");
    }

    #[test]
    fn a_display_that_refuses_or_goes_away_is_an_error() {
        let mut error = vec![0; 32];
        error[1] = 2;
        for answers in [error, Vec::new()] {
            assert!(display(answers).0.unwrap().does(&Step::Go(1, 1)).is_err());
        }
        let mut news = vec![34; 32];
        news.extend([1].iter().chain(&[0; 31]));
        assert!(display(news).0.unwrap().does(&Step::Go(1, 1)).is_ok(), "news isn't an answer");
    }
}
