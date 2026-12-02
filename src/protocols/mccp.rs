//! MCCP2 (MUD Client Compression Protocol v2), server-to-client.
//!
//! After `IAC SB MCCP2 IAC SE` every byte from the server is a zlib stream
//! until that stream ends; bytes after the end are plain Telnet again. The
//! [`TelnetSession`](crate::telnet::TelnetSession) handles switching; this
//! module only wraps the decompressor.

use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};

/// Result of feeding compressed bytes.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Inflated {
    /// Decompressed bytes.
    pub data: Vec<u8>,
    /// How many input bytes belonged to the compressed stream.
    pub consumed: usize,
    /// The compressed stream ended; remaining input is uncompressed.
    pub finished: bool,
}

/// Most decompressed bytes one [`Inflater::inflate`] call may produce. One
/// network read is at most 16 KiB of compressed input; ordinary MUD output
/// expands that to well under 1 MiB, so this only stops decompression bombs.
pub const MAX_OUTPUT_PER_CALL: usize = 4 * 1024 * 1024;

/// Most decompressed bytes one MCCP stream may produce in total, so a
/// server cannot get around the per-call limit with many small chunks.
pub const MAX_OUTPUT_PER_STREAM: u64 = 256 * 1024 * 1024;

/// Why decompression stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InflateError {
    /// The compressed data is invalid.
    Corrupt(String),
    /// The server sent more decompressed output than allowed (see
    /// [`MAX_OUTPUT_PER_CALL`] and [`MAX_OUTPUT_PER_STREAM`]).
    TooMuchOutput { limit: u64 },
}

impl std::fmt::Display for InflateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Corrupt(detail) => write!(f, "MCCP decompression failed: {detail}"),
            Self::TooMuchOutput { limit } => write!(
                f,
                "the server sent too much compressed data (over {} MiB decompressed)",
                limit / (1024 * 1024)
            ),
        }
    }
}

impl std::error::Error for InflateError {}

/// Incremental zlib decompressor for one MCCP stream.
pub struct Inflater {
    state: Box<InflateState>,
    total_in: u64,
    total_out: u64,
    max_per_call: usize,
    max_per_stream: u64,
}

impl std::fmt::Debug for Inflater {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Inflater")
            .field("total_in", &self.total_in)
            .field("total_out", &self.total_out)
            .finish()
    }
}

impl Default for Inflater {
    fn default() -> Self {
        Self::new()
    }
}

impl Inflater {
    pub fn new() -> Self {
        Self::with_limits(MAX_OUTPUT_PER_CALL, MAX_OUTPUT_PER_STREAM)
    }

    /// An inflater with custom output limits (see [`MAX_OUTPUT_PER_CALL`]).
    pub fn with_limits(max_per_call: usize, max_per_stream: u64) -> Self {
        Self {
            state: InflateState::new_boxed(DataFormat::Zlib),
            total_in: 0,
            total_out: 0,
            max_per_call,
            max_per_stream,
        }
    }

    /// Decompresses as much of `input` as belongs to the stream. Fails,
    /// keeping none of this call's output, if the output would go over the
    /// per-call or per-stream limit.
    pub fn inflate(&mut self, input: &[u8]) -> Result<Inflated, InflateError> {
        let mut result = Inflated::default();
        let mut buffer = vec![0_u8; 32 * 1024];
        loop {
            let step = inflate(
                &mut self.state,
                &input[result.consumed..],
                &mut buffer,
                MZFlush::None,
            );
            result.consumed += step.bytes_consumed;
            let call_total = result.data.len() + step.bytes_written;
            if call_total > self.max_per_call {
                return Err(InflateError::TooMuchOutput {
                    limit: self.max_per_call as u64,
                });
            }
            if self.total_out + call_total as u64 > self.max_per_stream {
                return Err(InflateError::TooMuchOutput {
                    limit: self.max_per_stream,
                });
            }
            result.data.extend_from_slice(&buffer[..step.bytes_written]);
            match step.status {
                Ok(MZStatus::StreamEnd) => {
                    result.finished = true;
                    break;
                }
                Ok(_) => {
                    let input_done = result.consumed >= input.len();
                    let output_full = step.bytes_written == buffer.len();
                    if (input_done && !output_full)
                        || (step.bytes_consumed == 0 && step.bytes_written == 0)
                    {
                        break;
                    }
                }
                // Needs more input than this chunk has.
                Err(MZError::Buf) => break,
                Err(error) => return Err(InflateError::Corrupt(format!("{error:?}"))),
            }
        }
        self.total_in += result.consumed as u64;
        self.total_out += result.data.len() as u64;
        Ok(result)
    }

    /// (compressed bytes received, decompressed bytes produced).
    pub fn totals(&self) -> (u64, u64) {
        (self.total_in, self.total_out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use miniz_oxide::deflate::compress_to_vec_zlib;

    #[test]
    fn inflates_complete_stream_and_reports_leftover() {
        let mut compressed = compress_to_vec_zlib(b"hello, compressed world\r\n", 6);
        let stream_len = compressed.len();
        compressed.extend_from_slice(b"plain");
        let mut inflater = Inflater::new();
        let result = inflater.inflate(&compressed).unwrap();
        assert_eq!(result.data, b"hello, compressed world\r\n");
        assert!(result.finished);
        assert_eq!(result.consumed, stream_len);
        assert_eq!(inflater.totals(), (stream_len as u64, 25));
    }

    #[test]
    fn inflates_byte_at_a_time() {
        let text = "A long line of MUD text. ".repeat(200);
        let compressed = compress_to_vec_zlib(text.as_bytes(), 9);
        let mut inflater = Inflater::new();
        let mut out = Vec::new();
        let mut finished = false;
        for byte in &compressed {
            let result = inflater.inflate(std::slice::from_ref(byte)).unwrap();
            assert_eq!(result.consumed, 1);
            out.extend(result.data);
            finished |= result.finished;
        }
        assert_eq!(out, text.as_bytes());
        assert!(finished);
    }

    #[test]
    fn large_output_from_small_input() {
        let text = vec![b'x'; 1_000_000];
        let compressed = compress_to_vec_zlib(&text, 9);
        let result = Inflater::new().inflate(&compressed).unwrap();
        assert_eq!(result.data.len(), 1_000_000);
        assert!(result.finished);
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(matches!(
            Inflater::new().inflate(b"this is not zlib data"),
            Err(InflateError::Corrupt(_))
        ));
    }

    #[test]
    fn output_exactly_at_the_call_limit_is_allowed() {
        let text = "A long line of MUD text. ".repeat(400); // 10,000 bytes
        let compressed = compress_to_vec_zlib(text.as_bytes(), 9);
        let mut inflater = Inflater::with_limits(text.len(), u64::MAX);
        let result = inflater.inflate(&compressed).unwrap();
        assert_eq!(result.data, text.as_bytes());
        assert!(result.finished);
    }

    #[test]
    fn output_over_the_call_limit_is_an_error() {
        let text = "A long line of MUD text. ".repeat(400);
        let compressed = compress_to_vec_zlib(text.as_bytes(), 9);
        let limit = text.len() - 1;
        let mut inflater = Inflater::with_limits(limit, u64::MAX);
        assert_eq!(
            inflater.inflate(&compressed),
            Err(InflateError::TooMuchOutput {
                limit: limit as u64
            })
        );
        // Nothing from the failed call is counted as produced.
        assert_eq!(inflater.totals().1, 0);
    }

    #[test]
    fn decompression_bomb_is_stopped_at_the_default_limit() {
        // ~5 KiB of zlib that expands past the 4 MiB per-call limit.
        let compressed = compress_to_vec_zlib(&vec![b'x'; MAX_OUTPUT_PER_CALL + 1], 9);
        assert!(compressed.len() < 16 * 1024, "fits in one network read");
        assert_eq!(
            Inflater::new().inflate(&compressed),
            Err(InflateError::TooMuchOutput {
                limit: MAX_OUTPUT_PER_CALL as u64
            })
        );
    }

    /// Many small calls, each under the per-call limit, still hit the
    /// per-stream limit.
    #[test]
    fn stream_limit_applies_across_calls() {
        let text = "A long line of MUD text. ".repeat(400);
        let compressed = compress_to_vec_zlib(text.as_bytes(), 9);
        let stream_limit = 5_000;
        let mut inflater = Inflater::with_limits(1_000_000, stream_limit);
        let mut produced = 0;
        let mut error = None;
        for byte in &compressed {
            match inflater.inflate(std::slice::from_ref(byte)) {
                Ok(result) => produced += result.data.len() as u64,
                Err(e) => {
                    error = Some(e);
                    break;
                }
            }
        }
        assert_eq!(
            error,
            Some(InflateError::TooMuchOutput {
                limit: stream_limit
            })
        );
        assert!(produced <= stream_limit);
        assert_eq!(inflater.totals().1, produced);
    }

    #[test]
    fn stream_exactly_at_the_stream_limit_is_allowed() {
        let text = "A long line of MUD text. ".repeat(400);
        let compressed = compress_to_vec_zlib(text.as_bytes(), 9);
        let mut inflater = Inflater::with_limits(1_000_000, text.len() as u64);
        let mut out = Vec::new();
        for byte in &compressed {
            out.extend(inflater.inflate(std::slice::from_ref(byte)).unwrap().data);
        }
        assert_eq!(out, text.as_bytes());
    }

    #[test]
    fn limit_error_message_is_readable() {
        let message = InflateError::TooMuchOutput {
            limit: MAX_OUTPUT_PER_CALL as u64,
        }
        .to_string();
        assert!(message.contains("too much compressed data"));
        assert!(message.contains("4 MiB"));
    }
}
