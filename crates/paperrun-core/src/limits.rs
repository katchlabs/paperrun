//! Safety, sizing, and expansion limits enforced across compilation and rendering.

/// Maximum input DOCX archive size in bytes (8 MiB).
pub(crate) const MAX_SOURCE_BYTES: usize = 8 * 1024 * 1024;

/// Maximum number of entries allowed inside a DOCX ZIP package.
pub(crate) const MAX_ZIP_ENTRIES: usize = 512;

/// Maximum total uncompressed size across all ZIP entries (32 MiB).
pub(crate) const MAX_EXPANDED_ZIP_BYTES: u64 = 32 * 1024 * 1024;

/// Maximum XML node count per XML part to guard against entity/node floods.
pub(crate) const MAX_XML_NODES: u32 = 250_000;

/// Maximum pixel count for any embedded raster image (`width * height`).
pub(crate) const MAX_IMAGE_PIXELS: u64 = 16_000_000;

/// Maximum control-block (`if`/`for`) nesting depth in a template.
pub(crate) const MAX_NESTING_DEPTH: usize = 8;

/// Maximum number of items allowed in a single loop list.
pub(crate) const MAX_LOOP_ROWS: usize = 1_000;

/// Maximum total evaluated AST steps during a single render (guards nested loops).
pub(crate) const MAX_EXPANDED_NODES: usize = 15_000;

/// Maximum character length of a single rendered scalar field value.
pub(crate) const MAX_VALUE_CHARS: usize = 8_192;

/// Maximum number of signing targets allowed in a single template.
pub(crate) const MAX_TARGETS: usize = 256;

/// Maximum rendered DOCX or PDF byte size (32 MiB each).
pub(crate) const MAX_OUTPUT_BYTES: usize = 32 * 1024 * 1024;

/// Allowed signing target width range in points.
pub(crate) const MIN_TARGET_WIDTH_PT: u16 = 35;
pub(crate) const MAX_TARGET_WIDTH_PT: u16 = 480;

/// Allowed signing target height range in points.
pub(crate) const MIN_TARGET_HEIGHT_PT: u16 = 15;
pub(crate) const MAX_TARGET_HEIGHT_PT: u16 = 100;

/// Allowed PDF page count range.
pub(crate) const MIN_PAGES: usize = 1;
pub(crate) const MAX_PAGES: usize = 100;

/// Allowed PDF page dimension range in points.
pub(crate) const MIN_PAGE_PT: f64 = 144.0;
pub(crate) const MAX_PAGE_PT: f64 = 1_500.0;

/// Maximum allowed deviation (in points) between requested and laid-out target size.
pub(crate) const TARGET_SIZE_TOLERANCE_PT: f64 = 0.25;

/// Maximum allowed shear/rotation component magnitude on a signing target matrix.
pub(crate) const TARGET_ROTATION_TOLERANCE: f64 = 0.05;

/// Sub-point boundary tolerance for floating-point rounding when checking page edges.
pub(crate) const PAGE_EDGE_TOLERANCE_PT: f64 = 0.05;
