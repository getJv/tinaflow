use std::{fs, io, path::Path};

/// Read a 16 kHz mono PCM16 WAV file for transcription.
pub fn read_wav_pcm_f32(path: impl AsRef<Path>) -> io::Result<Vec<f32>> {
    parse_wav_pcm_f32(&fs::read(path)?)
}

/// Decode little-endian 16 kHz mono PCM16 WAV samples.
pub fn parse_wav_pcm_f32(bytes: &[u8]) -> io::Result<Vec<f32>> {
    Ok(pcm16_data(bytes)?
        .as_chunks::<2>()
        .0
        .iter()
        .map(|sample| f32::from(i16::from_le_bytes(*sample)) / 32768.0)
        .collect())
}

pub(crate) fn pcm16_data(bytes: &[u8]) -> io::Result<&[u8]> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(invalid("expected a RIFF/WAVE header"));
    }
    let mut chunks = bytes[8..]
        .get(..u32_le(&bytes[4..8]) as usize)
        .and_then(|riff| riff.get(4..))
        .ok_or_else(|| invalid("invalid RIFF size"))?;
    let mut has_format = false;
    let mut data = None;
    while !chunks.is_empty() {
        if chunks.len() < 8 {
            return Err(invalid("truncated WAV chunk header"));
        }
        let id = &chunks[..4];
        let size = u32_le(&chunks[4..8]) as usize;
        let (chunk, rest) = chunks[8..]
            .split_at_checked(size)
            .ok_or_else(|| invalid("truncated WAV chunk"))?;
        chunks = rest
            .get(size % 2..)
            .ok_or_else(|| invalid("missing WAV chunk padding"))?;
        match id {
            b"fmt " if !has_format => {
                if chunk.len() < 16
                    || u16_le(&chunk[..2]) != 1
                    || u16_le(&chunk[2..4]) != 1
                    || u32_le(&chunk[4..8]) != 16_000
                    || u32_le(&chunk[8..12]) != 32_000
                    || u16_le(&chunk[12..14]) != 2
                    || u16_le(&chunk[14..16]) != 16
                {
                    return Err(invalid("expected 16 kHz mono PCM16 WAV audio"));
                }
                has_format = true;
            }
            b"data" if has_format && data.is_none() => data = Some(chunk),
            b"fmt " | b"data" => return Err(invalid("unexpected WAV chunk order")),
            _ => {}
        }
    }

    let pcm = data.ok_or_else(|| invalid("missing WAV data chunk"))?;
    let (_, remainder) = pcm.as_chunks::<2>();
    if !remainder.is_empty() {
        return Err(invalid("incomplete PCM16 sample"));
    }
    Ok(pcm)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn u16_le(bytes: &[u8]) -> u16 {
    u16::from_le_bytes(bytes.try_into().unwrap())
}

fn u32_le(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes.try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORMAT: [u8; 16] = [1, 0, 1, 0, 128, 62, 0, 0, 0, 125, 0, 0, 2, 0, 16, 0];

    fn wav(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let mut result = b"RIFF\0\0\0\0WAVE".to_vec();
        for (id, data) in chunks {
            result.extend(*id);
            result.extend((data.len() as u32).to_le_bytes());
            result.extend(*data);
            if data.len() % 2 != 0 {
                result.push(0);
            }
        }
        let size = (result.len() - 8) as u32;
        result[4..8].copy_from_slice(&size.to_le_bytes());
        result
    }

    #[test]
    fn reads_and_scales_little_endian_samples() {
        let data: Vec<u8> = [i16::MIN, -16_384, 0, 16_384, i16::MAX]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio.wav");
        fs::write(&path, wav(&[(b"fmt ", &FORMAT), (b"data", &data)])).unwrap();
        assert_eq!(
            read_wav_pcm_f32(&path).unwrap(),
            [-1.0, -0.5, 0.0, 0.5, 32767.0 / 32768.0]
        );
        assert_eq!(
            read_wav_pcm_f32(dir.path().join("missing.wav"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn skips_padded_extra_chunks_and_accepts_empty_audio() {
        let valid = wav(&[
            (b"JUNK", b"odd"),
            (b"fmt ", &FORMAT),
            (b"LIST", b"info"),
            (b"data", &[0, 64]),
        ]);
        assert_eq!(parse_wav_pcm_f32(&valid).unwrap(), [0.5]);
        assert!(
            parse_wav_pcm_f32(&wav(&[(b"fmt ", &FORMAT), (b"data", &[])]))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn rejects_invalid_headers_and_incomplete_data() {
        let mut truncated = wav(&[(b"fmt ", &FORMAT), (b"data", &[1, 0])]);
        truncated.pop();
        for invalid in [
            b"RIFX\x04\0\0\0WAVE".to_vec(),
            b"RIFF\x04\0\0\0XXXX".to_vec(),
            b"RIFF\x0c\0\0\0WAVEdata\x01\0\0\0".to_vec(),
            wav(&[(b"fmt ", &FORMAT)]),
            wav(&[(b"data", &[])]),
            wav(&[(b"fmt ", &FORMAT), (b"data", &[0])]),
            truncated,
        ] {
            assert_eq!(
                parse_wav_pcm_f32(&invalid).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
    }

    #[test]
    fn rejects_unsupported_formats() {
        for (offset, value) in [(0, 3), (2, 2), (4, 0), (8, 1), (12, 4), (14, 24)] {
            let mut format = FORMAT;
            format[offset] = value;
            let invalid = wav(&[(b"fmt ", &format), (b"data", &[])]);
            assert_eq!(
                parse_wav_pcm_f32(&invalid).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
    }
}
