use super::*;
use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRowOfPlane,
    CVPixelBufferGetHeight, CVPixelBufferGetHeightOfPlane, CVPixelBufferGetPixelFormatType,
    CVPixelBufferGetPlaneCount, CVPixelBufferGetWidth, CVPixelBufferGetWidthOfPlane,
    CVPixelBufferIsPlanar, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferPool,
    CVPixelBufferUnlockBaseAddress, kCVPixelBufferCGBitmapContextCompatibilityKey,
    kCVPixelBufferCGImageCompatibilityKey, kCVPixelBufferHeightKey,
    kCVPixelBufferIOSurfacePropertiesKey, kCVPixelBufferMetalCompatibilityKey,
    kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferWidthKey,
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
};
use std::ptr::NonNull;

pub(super) type Surface = CFRetained<CVPixelBuffer>;

#[derive(Default)]
pub(super) struct SurfaceUploadState {
    pool: Option<SurfacePool>,
}

struct SurfacePool {
    dimensions: (u32, u32),
    buffer_pool: CFRetained<CVPixelBufferPool>,
}

impl SurfaceUploadState {
    pub(super) fn update(&mut self, layer: &RenderedLayer) -> std::result::Result<Surface, String> {
        let dimensions = (layer.width(), layer.height());
        if dimensions.0 == 0 || dimensions.1 == 0 {
            return Err("Cannot upload an empty surface".to_string());
        }
        let pool = match self.pool.as_mut() {
            Some(pool) if pool.dimensions == dimensions => pool,
            _ => self.pool.insert(SurfacePool::new(dimensions)?),
        };

        // Core Video recycles only buffers returned to the pool. Allocating on
        // every upload preserves frames still retained by GPUI or a pan anchor,
        // while allowing their storage to be reused after the last owner drops.
        let surface = pool.allocate()?;
        write_surface_pixels(
            &surface,
            dimensions.0 as usize,
            dimensions.1 as usize,
            layer.pixels(),
            layer.alpha_mode(),
        )?;
        Ok(surface)
    }
}

impl SurfacePool {
    fn new(dimensions: (u32, u32)) -> std::result::Result<Self, String> {
        let attributes = surface_pixel_buffer_attributes(dimensions);
        let mut pool = std::ptr::null_mut();
        // SAFETY: the dictionary uses the documented CFString keys and CF
        // value types, and `pool` is a valid, initialized output pointer.
        let status = unsafe {
            CVPixelBufferPool::create(
                None,
                None,
                Some(attributes.as_opaque()),
                NonNull::from(&mut pool),
            )
        };
        if status != 0 {
            return Err(format!("Failed to create CVPixelBufferPool: {status}"));
        }
        let pool = NonNull::new(pool)
            .ok_or_else(|| "CVPixelBufferPool creation returned a null pool".to_string())?;
        Ok(Self {
            dimensions,
            // SAFETY: a successful Create call returns an owned reference.
            buffer_pool: unsafe { CFRetained::from_raw(pool) },
        })
    }

    fn allocate(&self) -> std::result::Result<Surface, String> {
        let mut surface = std::ptr::null_mut();
        // SAFETY: the pool is valid and `surface` is a writable output pointer.
        let status = unsafe {
            CVPixelBufferPool::create_pixel_buffer(
                None,
                &self.buffer_pool,
                NonNull::from(&mut surface),
            )
        };
        if status != 0 {
            return Err(format!(
                "Failed to allocate CVPixelBuffer from pool: {status}"
            ));
        }
        let surface = NonNull::new(surface)
            .ok_or_else(|| "CVPixelBufferPool returned a null pixel buffer".to_string())?;
        // SAFETY: a successful CreatePixelBuffer call returns an owned reference.
        Ok(unsafe { CFRetained::from_raw(surface) })
    }
}

fn surface_pixel_buffer_attributes(
    (width, height): (u32, u32),
) -> CFRetained<CFDictionary<CFString, CFType>> {
    let width = CFNumber::new_i64(i64::from(width));
    let height = CFNumber::new_i64(i64::from(height));
    let format = CFNumber::new_i64(i64::from(kCVPixelFormatType_420YpCbCr8BiPlanarFullRange));
    let iosurface = CFDictionary::<CFString, CFType>::empty();
    let compatible = CFBoolean::new(true);
    // SAFETY: these framework-provided CFString constants are immutable.
    let keys = unsafe {
        [
            kCVPixelBufferWidthKey,
            kCVPixelBufferHeightKey,
            kCVPixelBufferPixelFormatTypeKey,
            kCVPixelBufferIOSurfacePropertiesKey,
            kCVPixelBufferMetalCompatibilityKey,
            kCVPixelBufferCGImageCompatibilityKey,
            kCVPixelBufferCGBitmapContextCompatibilityKey,
        ]
    };
    CFDictionary::from_slices(
        &keys,
        &[
            width.as_ref(),
            height.as_ref(),
            format.as_ref(),
            iosurface.as_ref(),
            compatible.as_ref(),
            compatible.as_ref(),
            compatible.as_ref(),
        ],
    )
}

// Called only before a newly allocated pool buffer is exposed to other owners.
fn write_surface_pixels(
    pixel_buffer: &CVPixelBuffer,
    width: usize,
    height: usize,
    rgba_pixels: &[u8],
    alpha_mode: AlphaMode,
) -> std::result::Result<(), String> {
    let row_bytes = width
        .checked_mul(4)
        .ok_or_else(|| "Surface source row size overflowed".to_string())?;
    let expected_bytes = row_bytes
        .checked_mul(height)
        .ok_or_else(|| "Surface source size overflowed".to_string())?;
    if rgba_pixels.len() < expected_bytes {
        return Err(format!(
            "surface source has {} bytes, expected at least {expected_bytes} for {width}x{height}",
            rgba_pixels.len(),
        ));
    }
    if CVPixelBufferGetWidth(pixel_buffer) != width
        || CVPixelBufferGetHeight(pixel_buffer) != height
        || CVPixelBufferGetPixelFormatType(pixel_buffer)
            != kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
        || !CVPixelBufferIsPlanar(pixel_buffer)
        || CVPixelBufferGetPlaneCount(pixel_buffer) != 2
    {
        return Err("Expected a matching bi-planar 420f CVPixelBuffer".to_string());
    }

    let flags = CVPixelBufferLockFlags::empty();
    // SAFETY: the buffer is valid and has not been shared since allocation.
    let lock_status = unsafe { CVPixelBufferLockBaseAddress(pixel_buffer, flags) };
    if lock_status != 0 {
        return Err(format!(
            "Failed to lock CVPixelBuffer base address: {lock_status}"
        ));
    }

    let copy_result = (|| {
        let y_stride = CVPixelBufferGetBytesPerRowOfPlane(pixel_buffer, 0);
        let y_plane = CVPixelBufferGetBaseAddressOfPlane(pixel_buffer, 0).cast::<u8>();
        if y_plane.is_null() {
            return Err("CVPixelBuffer luma plane base address was null".to_string());
        }
        if CVPixelBufferGetWidthOfPlane(pixel_buffer, 0) < width
            || CVPixelBufferGetHeightOfPlane(pixel_buffer, 0) < height
            || y_stride < width
        {
            return Err("CVPixelBuffer luma plane is smaller than the source".to_string());
        }

        let uv_cols = width.div_ceil(2);
        let uv_rows = height.div_ceil(2);
        let uv_stride = CVPixelBufferGetBytesPerRowOfPlane(pixel_buffer, 1);
        let uv_plane = CVPixelBufferGetBaseAddressOfPlane(pixel_buffer, 1).cast::<u8>();
        if uv_plane.is_null() {
            return Err("CVPixelBuffer chroma plane base address was null".to_string());
        }
        if CVPixelBufferGetWidthOfPlane(pixel_buffer, 1) < uv_cols
            || CVPixelBufferGetHeightOfPlane(pixel_buffer, 1) < uv_rows
            || uv_stride < uv_cols * 2
        {
            return Err("CVPixelBuffer chroma plane is smaller than the source".to_string());
        }

        for row in 0..height {
            let src = &rgba_pixels[row * row_bytes..(row + 1) * row_bytes];
            // SAFETY: the buffer is locked, no other owner can access this
            // allocation, and the checked plane dimensions and stride contain
            // `width` writable bytes in this row.
            let dst = unsafe { std::slice::from_raw_parts_mut(y_plane.add(row * y_stride), width) };
            for (dst, px) in dst.iter_mut().zip(src.as_chunks::<4>().0.iter()) {
                let (r, g, b) = straight_rgb(px, alpha_mode);
                *dst = luma_full_range(r, g, b);
            }
        }

        for uv_row in 0..uv_rows {
            let y0 = uv_row * 2;
            let rows = if y0 + 1 < height { 2 } else { 1 };
            let row0 = &rgba_pixels[y0 * row_bytes..(y0 + 1) * row_bytes];
            let row1 = &rgba_pixels[(y0 + rows - 1) * row_bytes..(y0 + rows) * row_bytes];
            // SAFETY: as above, the validated chroma row contains two bytes
            // per chroma sample and remains locked throughout the conversion.
            let dst = unsafe {
                std::slice::from_raw_parts_mut(uv_plane.add(uv_row * uv_stride), uv_cols * 2)
            };
            for (uv_col, dst) in dst.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                let x0 = uv_col * 2;
                let cols = if x0 + 1 < width { 2 } else { 1 };
                let mut r_sum: u32 = 0;
                let mut g_sum: u32 = 0;
                let mut b_sum: u32 = 0;
                for source_row in [row0, row1].iter().take(rows) {
                    for x in x0..x0 + cols {
                        let (r, g, b) = straight_rgb(&source_row[x * 4..x * 4 + 4], alpha_mode);
                        r_sum += u32::from(r);
                        g_sum += u32::from(g);
                        b_sum += u32::from(b);
                    }
                }
                let sample_count = (rows * cols) as u32;
                let r = (r_sum / sample_count) as u8;
                let g = (g_sum / sample_count) as u8;
                let b = (b_sum / sample_count) as u8;
                let (_, cb, cr) = rgb_to_ycbcr_full_range(r, g, b);
                dst[0] = cb;
                dst[1] = cr;
            }
        }
        Ok(())
    })();

    // SAFETY: the successful lock above used the same flags, and all plane
    // slices have gone out of scope before unlocking.
    let unlock_status = unsafe { CVPixelBufferUnlockBaseAddress(pixel_buffer, flags) };
    if unlock_status != 0 {
        return match copy_result {
            Ok(()) => Err(format!(
                "Failed to unlock CVPixelBuffer base address: {unlock_status}"
            )),
            Err(copy_err) => Err(format!(
                "Failed to unlock CVPixelBuffer base address: {unlock_status}; copy error: {copy_err}"
            )),
        };
    }
    copy_result
}

/// Straight RGB of one pixel, undoing premultiplication only where the alpha
/// says it changed something. A plot's base layer is opaque, so this is a
/// branch per pixel rather than a full-frame divide.
#[inline]
fn straight_rgb(px: &[u8], alpha_mode: AlphaMode) -> (u8, u8, u8) {
    let (r, g, b, a) = (px[0], px[1], px[2], px[3]);
    match alpha_mode {
        AlphaMode::Straight => (r, g, b),
        AlphaMode::Premultiplied => match a {
            255 => (r, g, b),
            0 => (0, 0, 0),
            a => {
                let a = u32::from(a);
                let un = |c: u8| ((u32::from(c) * 255 + a / 2) / a).min(255) as u8;
                (un(r), un(g), un(b))
            }
        },
    }
}

#[inline]
fn luma_full_range(r: u8, g: u8, b: u8) -> u8 {
    ((77 * i32::from(r) + 150 * i32::from(g) + 29 * i32::from(b) + 128) >> 8).clamp(0, 255) as u8
}

fn rgb_to_ycbcr_full_range(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    let r = r as i32;
    let g = g as i32;
    let b = b as i32;

    let y = ((77 * r + 150 * g + 29 * b + 128) >> 8).clamp(0, 255) as u8;
    let cb = (((-43 * r - 85 * g + 128 * b + 128) >> 8) + 128).clamp(0, 255) as u8;
    let cr = (((128 * r - 107 * g - 21 * b + 128) >> 8) + 128).clamp(0, 255) as u8;

    (y, cb, cr)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn straight_layer(width: u32, height: u32, pixels: Vec<u8>) -> RenderedLayer {
        RenderedLayer::from_straight_image(Arc::new(RuvizImage::new(width, height, pixels)))
    }

    fn read_surface(buffer: &CVPixelBuffer) -> Vec<u8> {
        let flags = CVPixelBufferLockFlags::ReadOnly;
        // SAFETY: this function only reads the retained buffer while locked.
        assert_eq!(unsafe { CVPixelBufferLockBaseAddress(buffer, flags) }, 0);
        let mut bytes = Vec::new();
        for plane in 0..2 {
            let stride = CVPixelBufferGetBytesPerRowOfPlane(buffer, plane);
            let rows = CVPixelBufferGetHeightOfPlane(buffer, plane);
            let cols = CVPixelBufferGetWidthOfPlane(buffer, plane) * if plane == 1 { 2 } else { 1 };
            let base = CVPixelBufferGetBaseAddressOfPlane(buffer, plane).cast::<u8>();
            assert!(!base.is_null());
            assert!(stride >= cols);
            for row in 0..rows {
                // SAFETY: the buffer is locked and the Core Video plane
                // dimensions describe this valid, readable row.
                bytes.extend_from_slice(unsafe {
                    std::slice::from_raw_parts(base.add(row * stride), cols)
                });
            }
        }
        // SAFETY: this balances the successful lock with the same flags.
        assert_eq!(unsafe { CVPixelBufferUnlockBaseAddress(buffer, flags) }, 0);
        bytes
    }

    #[test]
    fn straight_rgb_undoes_premultiplication_only_where_alpha_asks() {
        assert_eq!(
            straight_rgb(&[10, 20, 30, 255], AlphaMode::Premultiplied),
            (10, 20, 30)
        );
        assert_eq!(
            straight_rgb(&[10, 20, 30, 0], AlphaMode::Premultiplied),
            (0, 0, 0)
        );
        assert_eq!(
            straight_rgb(&[64, 32, 16, 128], AlphaMode::Premultiplied),
            (128, 64, 32)
        );
        assert_eq!(
            straight_rgb(&[64, 32, 16, 128], AlphaMode::Straight),
            (64, 32, 16)
        );
    }

    #[test]
    fn surface_upload_from_premultiplied_layer_matches_straight_layer() {
        let straight = straight_layer(
            2,
            2,
            vec![
                200, 100, 50, 255, 128, 64, 32, 128, 0, 0, 255, 255, 255, 255, 255, 255,
            ],
        );
        let premultiplied = RenderedLayer::from_premultiplied_pixels(
            2,
            2,
            vec![
                200, 100, 50, 255, 64, 32, 16, 128, 0, 0, 255, 255, 255, 255, 255, 255,
            ],
        );
        let mut upload = SurfaceUploadState::default();
        let a = upload.update(&straight).expect("straight upload");
        let b = upload.update(&premultiplied).expect("premultiplied upload");
        assert_eq!(read_surface(&a), read_surface(&b));
        assert!(
            !premultiplied.has_straight_view(),
            "no straight view was materialized"
        );
    }

    #[test]
    fn surface_upload_reuses_pool_when_size_is_stable() {
        let mut upload = SurfaceUploadState::default();
        let layer = straight_layer(2, 1, vec![1, 2, 3, 255, 4, 5, 6, 255]);
        let first = upload.update(&layer).expect("first upload");
        let pool = upload.pool.as_ref().unwrap().buffer_pool.clone();
        drop(first);
        let surface = upload.update(&layer).expect("second upload");

        assert_eq!(
            CFRetained::as_ptr(&pool),
            CFRetained::as_ptr(&upload.pool.as_ref().unwrap().buffer_pool)
        );
        assert_eq!(CVPixelBufferGetWidth(&surface), 2);
        assert_eq!(CVPixelBufferGetHeight(&surface), 1);
        assert_eq!(
            CVPixelBufferGetPixelFormatType(&surface),
            kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
        );
        assert!(CVPixelBufferIsPlanar(&surface));
        assert_eq!(CVPixelBufferGetPlaneCount(&surface), 2);
    }

    #[test]
    fn surface_upload_does_not_mutate_a_still_held_frame() {
        let mut upload = SurfaceUploadState::default();
        let first = upload
            .update(&straight_layer(2, 2, [255, 0, 0, 255].repeat(4)))
            .expect("first upload");
        let held_pixels = read_surface(&first);
        let second = upload
            .update(&straight_layer(2, 2, [0, 0, 255, 255].repeat(4)))
            .expect("second upload");

        assert_ne!(CFRetained::as_ptr(&first), CFRetained::as_ptr(&second));
        assert_eq!(read_surface(&first), held_pixels);
        assert_ne!(read_surface(&second), held_pixels);
    }

    #[test]
    fn surface_upload_replaces_pool_when_dimensions_change() {
        let mut upload = SurfaceUploadState::default();
        let first = upload
            .update(&straight_layer(2, 2, [255, 0, 0, 255].repeat(4)))
            .expect("first upload");
        let pool = upload.pool.as_ref().unwrap().buffer_pool.clone();
        let held_pixels = read_surface(&first);
        let second = upload
            .update(&straight_layer(4, 2, [0, 0, 255, 255].repeat(8)))
            .expect("resized upload");

        assert_ne!(
            CFRetained::as_ptr(&pool),
            CFRetained::as_ptr(&upload.pool.as_ref().unwrap().buffer_pool)
        );
        assert_eq!(CVPixelBufferGetWidth(&second), 4);
        assert_eq!(CVPixelBufferGetHeight(&second), 2);
        assert_eq!(read_surface(&first), held_pixels);
    }

    #[test]
    fn retained_surface_outlives_source_and_pool() {
        let retained = {
            let mut upload = SurfaceUploadState::default();
            let source = upload
                .update(&straight_layer(2, 2, [255, 0, 0, 255].repeat(4)))
                .expect("surface upload");
            source.clone()
        };

        assert_eq!(CVPixelBufferGetWidth(&retained), 2);
        assert_eq!(CVPixelBufferGetHeight(&retained), 2);
        assert_eq!(
            CVPixelBufferGetPixelFormatType(&retained),
            kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
        );
        assert_eq!(read_surface(&retained).len(), 6);
    }

    #[test]
    fn active_backend_reports_fast_path_for_surface_backed_frames() {
        let mut upload = SurfaceUploadState::default();
        let surface = upload
            .update(&straight_layer(2, 2, [255, 0, 0, 255].repeat(4)))
            .expect("surface upload");
        let frame = CachedFrame {
            request: RenderRequest::new((320, 240), 1.0, 0.0, PresentationMode::Hybrid),
            base_generation: 0,
            primary: PrimaryFrame::Surface(surface),
            overlay_image: None,
            stats: FrameStats::default(),
            target: RenderTargetKind::Surface,
            view: None,
        };

        assert_eq!(
            active_backend_for_frame(&frame),
            ActiveBackend::HybridFastPath
        );
    }
}
