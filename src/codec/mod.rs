pub mod deflate;
pub mod inflate;
pub mod joaat;
pub mod murmur3;

#[derive(Debug)]
pub enum CodecError {
    UnexpectedEof(&'static str),
    InvalidFormat(String),
    Unsupported(String),
    ChecksumMismatch { expected: u32, actual: u32 },
}

impl std::fmt::Display for CodecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnexpectedEof(context) => write!(f, "unexpected end of {context}"),
            Self::InvalidFormat(message) | Self::Unsupported(message) => f.write_str(message),
            Self::ChecksumMismatch { expected, actual } => {
                write!(f, "checksum mismatch {expected:#x} vs {actual:#x}")
            }
        }
    }
}
