//! The argument frame of a type-erased call: every ABI value of one export, in declaration
//! order. A host that can't call C (a JVM) sends a frame and an export's position instead, so
//! one entry point serves every method. The generated writer mirrors each read, and the
//! fingerprint handshake has already matched the two: a malformed frame is a bug and panics.
//! Encoded values inside it are still decoded, and rejected, by the export itself.
use super::*;
use crate::value::{Reader, Value};

/// Reads its arguments from the frame, then calls the generated C wrapper.
pub type Thunk = unsafe fn(&mut Frame) -> BridgeResult;

pub struct Frame<'a> {
    reader: Reader<'a>,
    invoke: extern "C" fn(usize, BridgeResult) -> u8,
    release: extern "C" fn(usize),
}

impl<'a> Frame<'a> {
    /// Callbacks arrive as the host's IDs; these functions take such an ID as their context.
    pub fn new(
        bytes: &'a [u8],
        invoke: extern "C" fn(usize, BridgeResult) -> u8,
        release: extern "C" fn(usize),
    ) -> Self {
        Self {
            reader: Reader::new(bytes),
            invoke,
            release,
        }
    }
    /// # Safety
    /// The host must have written a live, correctly typed value for this position. Borrowed
    /// bytes point into the frame, which outlives the call.
    pub unsafe fn read<T: FrameValue>(&mut self) -> T {
        T::read(self)
    }
    fn integer<T: Value>(&mut self) -> T {
        T::read(&mut self.reader).expect("malformed argument frame")
    }
}

/// The few C types arguments cross as.
pub trait FrameValue {
    fn read(frame: &mut Frame) -> Self;
}
impl FrameValue for u32 {
    fn read(frame: &mut Frame) -> Self {
        frame.integer()
    }
}
impl FrameValue for u64 {
    fn read(frame: &mut Frame) -> Self {
        frame.integer()
    }
}
impl FrameValue for *const c_void {
    fn read(frame: &mut Frame) -> Self {
        frame.integer::<u64>() as usize as Self
    }
}
impl FrameValue for Bytes {
    fn read(frame: &mut Frame) -> Self {
        let len = frame.integer::<u32>() as usize;
        let bytes = frame.reader.take(len).expect("malformed argument frame");
        Self {
            data: bytes.as_ptr(),
            len,
        }
    }
}
impl FrameValue for HostCallback {
    fn read(frame: &mut Frame) -> Self {
        let context = frame.integer::<u64>() as usize;
        let present = context != 0;
        Self {
            context,
            invoke: present.then_some(frame.invoke),
            release: present.then_some(frame.release),
        }
    }
}
