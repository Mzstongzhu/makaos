//! Global lock used to protect the shell state.

pub use crate::vga::SpinLock as Mutex;
