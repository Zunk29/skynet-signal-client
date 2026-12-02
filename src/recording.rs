#[cfg(any(windows, test))]
const RATE: u32 = 16_000;

#[cfg(any(windows, test))]
fn phrase(text: &str, greeting: bool) -> bool {
    let text = text.to_lowercase().replace('ё', "е");
    let words: Vec<_> = text
        .split(|c: char| !c.is_alphabetic())
        .filter(|word| !word.is_empty())
        .collect();
    words.windows(2).any(|pair| {
        if greeting {
            matches!(pair, ["добрый", "день" | "вечер"] | ["доброе", "утро"])
        } else {
            pair == ["до", "свидания"]
        }
    })
}

#[cfg(any(windows, test))]
fn wav(pcm: &[i16]) -> Vec<u8> {
    let size = (pcm.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + size as usize);
    out.extend(b"RIFF");
    out.extend((36 + size).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16_u32.to_le_bytes());
    out.extend(1_u16.to_le_bytes());
    out.extend(1_u16.to_le_bytes());
    out.extend(RATE.to_le_bytes());
    out.extend((RATE * 2).to_le_bytes());
    out.extend(2_u16.to_le_bytes());
    out.extend(16_u16.to_le_bytes());
    out.extend(b"data");
    out.extend(size.to_le_bytes());
    for sample in pcm {
        out.extend(sample.to_le_bytes());
    }
    out
}

#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub use windows::*;

#[cfg(not(windows))]
pub struct Capture;

#[cfg(not(windows))]
impl Capture {
    pub fn new() -> Self {
        Self
    }
    pub fn arm(&mut self, _: &str, _: &str, _: &str) -> Result<(), &'static str> {
        Err("Нативный захват доступен в сборке Windows.")
    }
    pub fn disarm(&mut self) {}
    pub fn is_busy(&self) -> bool {
        false
    }
    pub fn state(&mut self) -> Option<&'static str> {
        None
    }
    pub fn manual(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_whole_phrases_and_valid_wav_layout() {
        assert!(phrase("Добрый день! Чем помочь?", true));
        assert!(!phrase("недобрый день", true));
        assert!(phrase("Спасибо, до свидания.", false));
        let bytes = wav(&[-1, 0, 1]);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[4..8], &(bytes.len() as u32 - 8).to_le_bytes());
        assert_eq!(&bytes[24..28], &16_000_u32.to_le_bytes());
        assert_eq!(&bytes[44..], &[255, 255, 0, 0, 1, 0]);
    }
}
