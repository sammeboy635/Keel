//! Records everything that the components of a keel program send, to files that Foxglove and the `mcap`
//! tools can open.

mod recorder;

pub use recorder::{Recorder, RecorderCmd, RecorderEvent, RecorderParams, RecorderTlm};
