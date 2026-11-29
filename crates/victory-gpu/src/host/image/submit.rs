//! The image's side of a submission: plan, take, record, land, done, and the
//! census (frame-build P8). Until the wiring lands nothing here runs.

/// Whether the wiring of the image into `Host::submit` is in this build. The
/// wiring (P8) sets this; `image::start` (P6) reads it and, while it is false,
/// never sets `shadow::IMAGE_READY`, so a build without the wiring runs the
/// layer as it was.
pub(super) const WIRED: bool = false;
