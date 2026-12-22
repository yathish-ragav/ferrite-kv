// Development-only workspace: compile the actual protocol source and the
// reviewed reference oracles without linking the server, storage or AOF.
#[path = "../../src/protocol/decoder/reference.rs"]
mod decoder_reference;
#[path = "../../src/protocol/encoder/reference.rs"]
mod encoder_reference;
#[path = "../../src/protocol/mod.rs"]
mod protocol;

mod decoder_streaming;
mod structured_encoder;

pub use decoder_streaming::check as decoder_streaming;
pub use structured_encoder::check as structured_encoder;
