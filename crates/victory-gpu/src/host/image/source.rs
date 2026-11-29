//! Where the capture reads title memory from: parts of our own view of the
//! same pages, opened as heaps on the opener thread so the copy queue can
//! copy out of them with no CPU copy (frame-build P6).
