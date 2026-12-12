//! Scanning (M1): Pass A lists folders with the fast per-OS listing in
//! `fsio`; Pass B reads dates and EXIF. A per-volume scheduler keeps a slow
//! NAS from starving local disks. Never requests the four NFS attributes
//! that cost 250–315× (spikes/scanbench).
//!
//! An empty shell in M0.
