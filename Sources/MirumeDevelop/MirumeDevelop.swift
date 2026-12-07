/// MirumeDevelop — the non-destructive edit engine.
///
/// Turns a source (RAW, still, video frame) and an edit recipe into a Core
/// Image graph. GRDB-free and UI-free: the app's live canvas, the thumbnail
/// pipeline, export and `developbench` all drive the same graph. Every edit is
/// display-time GPU work; nothing here ever writes to a source file.
/// See PLAN.md, "Develop".
public enum MirumeDevelop {}
