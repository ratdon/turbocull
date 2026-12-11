//! Reading HEIF/HEIC/HIF files (design 5.7). The pixels come from the optional run-time
//! libheif decoder in the desktop crate; the core only reads the file within the limits.

use super::*;

/// Reads a HEIF file of at most `limits.heif_bytes` for the decoder.
pub fn read_source_heif(
    provider: &dyn FileSystemProvider,
    file: &FileRef,
    limits: DecodeLimits,
    cancellation: &CancellationToken,
) -> Result<Vec<u8>, PreviewError> {
    check_cancel(cancellation)?;
    read_whole_file(provider, file, limits.heif_bytes, cancellation)
}
