//! Structured error type for the core crate.
//!
//! Production paths never `unwrap()`/`expect()` (dev standards, `PLAN.md` §16);
//! every fallible operation returns [`Result`] with a typed [`enum@Error`].

use thiserror::Error;

/// Errors returned by core encoding/decoding and schema operations.
#[derive(Debug, Error)]
pub enum Error {
    /// Not enough bytes were available to decode a value.
    #[error("truncated input: needed {needed} bytes at offset {offset}, had {available}")]
    Truncated {
        /// Offset at which decoding failed.
        offset: usize,
        /// Bytes the decoder needed.
        needed: usize,
        /// Bytes actually available.
        available: usize,
    },

    /// Physical format version was not recognized by this decoder.
    #[error("unknown record format version: {0}")]
    UnknownFormatVersion(u8),

    /// A field carried a type tag the decoder does not know.
    #[error("unknown type tag: {0:#04x}")]
    UnknownTypeTag(u8),

    /// A varint was longer than the width of its target integer.
    #[error("malformed varint (exceeds target width)")]
    InvalidVarint,

    /// The record's stored checksum did not match the decoded body.
    #[error("crc32 mismatch: stored {stored:#010x}, computed {computed:#010x}")]
    CrcMismatch {
        /// Checksum read from the record trailer.
        stored: u32,
        /// Checksum computed over the record body.
        computed: u32,
    },

    /// A string field did not contain valid UTF-8.
    #[error("invalid utf-8 in string field: {0}")]
    Utf8(#[from] std::string::FromUtf8Error),

    /// A JSON field could not be (de)serialized.
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    /// A schema-level invariant was violated.
    #[error("schema error: {0}")]
    Schema(String),

    /// A record's encoded body exceeded the configured inline size limit.
    ///
    /// This prototype does not implement out-of-line overflow
    /// (`record-format.md` §8); oversized records are rejected rather than
    /// silently truncated, so the limitation is explicit.
    #[error("record too large: encoded {size} bytes exceeds inline limit {limit}")]
    RecordTooLarge {
        /// Encoded body size in bytes (excluding the CRC trailer).
        size: usize,
        /// Configured inline limit in bytes.
        limit: usize,
    },
}

/// Convenience alias for core results.
pub type Result<T> = std::result::Result<T, Error>;
