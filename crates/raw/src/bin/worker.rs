//! Sandboxed RAW unpack-only worker binary.
//!
//! Reads length-prefixed RAW byte buffers from `stdin`, unpacks sensor mosaics
//! via `mirume_raw::worker::unpack_bytes`, and writes framed `RawFrame`
//! responses to `stdout`. Performs zero filesystem I/O.

fn main() {
    if let Err(err) = mirume_raw::worker::serve_stdio() {
        eprintln!("mirume-raw-worker: {err}");
        std::process::exit(1);
    }
}
