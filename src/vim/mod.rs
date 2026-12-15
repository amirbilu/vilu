//! The editing model every window shares: lines, a cursor, and the
//! motions over them.

mod buffer;
mod window;

pub use buffer::Buffer;
pub use window::{Motion, Window};
