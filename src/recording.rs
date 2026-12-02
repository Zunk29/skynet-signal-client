const RATE: u32 = 16_000;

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

mod capture;
pub use capture::Capture;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_whole_phrases_in_the_right_phase() {
        for greeting in ["Добрый день! Чем помочь?", "Добрый вечер", "ДОБРОЕ, УТРО!"]
        {
            assert!(phrase(greeting, true), "{greeting}");
            assert!(!phrase(greeting, false), "{greeting}");
        }
        for other in ["недобрый день", "добрый рабочий день", "до свидания", ""]
        {
            assert!(!phrase(other, true), "{other}");
        }
        assert!(phrase("Спасибо, до свидания.", false));
        assert!(!phrase("до свиданиям", false));
    }

    #[test]
    fn writes_server_compatible_pcm16_mono_with_signed_samples() {
        let bytes = wav(&[i16::MIN, -1, 0, 1, i16::MAX]);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[4..8], &(bytes.len() as u32 - 8).to_le_bytes());
        assert_eq!(&bytes[8..16], b"WAVEfmt ");
        assert_eq!(&bytes[16..20], &16_u32.to_le_bytes()); // PCM format chunk size
        assert_eq!(&bytes[20..22], &1_u16.to_le_bytes()); // PCM
        assert_eq!(&bytes[22..24], &1_u16.to_le_bytes()); // Mono
        assert_eq!(&bytes[24..28], &16_000_u32.to_le_bytes());
        assert_eq!(&bytes[28..32], &32_000_u32.to_le_bytes()); // Bytes per second
        assert_eq!(&bytes[32..34], &2_u16.to_le_bytes()); // Bytes per sample
        assert_eq!(&bytes[34..36], &16_u16.to_le_bytes()); // Bits per sample
        assert_eq!(&bytes[36..40], b"data");
        assert_eq!(&bytes[40..44], &10_u32.to_le_bytes());
        assert_eq!(&bytes[44..], &[0, 128, 255, 255, 0, 0, 1, 0, 255, 127]);
    }
}
