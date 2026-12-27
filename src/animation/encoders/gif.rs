//! GIF encoder implementation
//!
//! Provides animated GIF encoding using the `gif` crate.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use gif::{Encoder as GifEncoderInner, Frame, Repeat};

use super::{Encoder, Quality};
use crate::core::{PlottingError, Result};

/// Animated GIF encoder
///
/// Encodes frames into an animated GIF file using color quantization
/// to reduce each frame to 256 colors.
///
/// # Example
///
/// ```rust,ignore
/// use ruviz::animation::encoders::{GifEncoder, Encoder, Quality};
///
/// let mut encoder = GifEncoder::new("output.gif", Quality::Medium)?;
/// encoder.init(800, 600)?;
///
/// // Encode frames...
/// encoder.encode_frame(&rgb_data, 0)?;
/// encoder.encode_frame(&rgb_data, 33)?;
///
/// Box::new(encoder).finalize()?;
/// ```
pub struct GifEncoder {
    encoder: Option<GifEncoderInner<BufWriter<File>>>,
    width: u16,
    height: u16,
    quality: Quality,
    frame_delay: u16,
    fps: Option<f64>,
    frame_index: u64,
    rgba_buf: Vec<u8>,
    initialized: bool,
    path: std::path::PathBuf,
}

impl GifEncoder {
    /// Create a new GIF encoder for the given output path
    ///
    /// # Arguments
    ///
    /// * `path` - Output file path
    /// * `quality` - Encoding quality (affects color quantization speed)
    pub fn new<P: AsRef<Path>>(path: P, quality: Quality) -> Result<Self> {
        Ok(Self {
            encoder: None,
            width: 0,
            height: 0,
            quality,
            frame_delay: 3, // 30 ms fallback; see set_framerate for accurate timing
            fps: None,
            frame_index: 0,
            rgba_buf: Vec::new(),
            initialized: false,
            path: path.as_ref().to_path_buf(),
        })
    }

    /// Set a uniform frame delay in centiseconds (1/100th of a second).
    ///
    /// This sets a fixed delay for every frame. For more accurate timing
    /// at non-round frame rates (e.g. 30 fps), prefer [`Encoder::set_framerate`]
    /// which uses cumulative rounding to minimize drift.
    pub fn with_frame_delay(mut self, delay_cs: u16) -> Self {
        self.fps = None;
        self.frame_delay = delay_cs;
        self
    }

    /// Set frame delay from framerate.
    ///
    /// Also enables cumulative rounding so that non-round rates like 30 fps
    /// produce accurate total duration instead of accumulating drift from
    /// uniform rounding.
    pub fn with_framerate(mut self, fps: f64) -> Result<Self> {
        self.set_framerate(fps)?;
        Ok(self)
    }

    /// Quantize RGB data to indexed color.
    ///
    /// Reuses `self.rgba_buf` across frames to avoid per-frame allocation
    /// of the RGBA conversion buffer. Palette and index arrays use fixed-size
    /// arrays in iterators instead of per-element `Vec`s.
    fn quantize_frame(&mut self, rgb_data: &[u8]) -> (Vec<u8>, Vec<u8>) {
        // Reuse RGBA buffer across frames
        self.rgba_buf.clear();
        for rgb in rgb_data.as_chunks::<3>().0 {
            self.rgba_buf.extend_from_slice(rgb);
            self.rgba_buf.push(255);
        }

        let nq = color_quant::NeuQuant::new(self.quality.to_gif_speed(), 256, &self.rgba_buf);

        // Build palette (256 * 3 bytes) using fixed arrays instead of per-entry Vec
        let palette: Vec<u8> = (0..256)
            .flat_map(|i| {
                if let Some(color) = nq.lookup(i) {
                    [color[0], color[1], color[2]]
                } else {
                    [0, 0, 0]
                }
            })
            .collect();

        let indices: Vec<u8> = self
            .rgba_buf
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| nq.index_of(pixel) as u8)
            .collect();

        (palette, indices)
    }
}

/// Convert GIF encoding errors to PlottingError
fn gif_error_to_plotting_error(err: gif::EncodingError) -> PlottingError {
    PlottingError::RenderError(format!("GIF encoding error: {}", err))
}

impl Encoder for GifEncoder {
    fn init(&mut self, width: u32, height: u32) -> Result<()> {
        if self.initialized {
            return Err(PlottingError::RenderError(
                "GIF encoder already initialized".into(),
            ));
        }

        self.width = u16::try_from(width).map_err(|_| {
            PlottingError::InvalidInput(format!(
                "GIF width {width} exceeds the format maximum of {} pixels",
                u16::MAX
            ))
        })?;
        self.height = u16::try_from(height).map_err(|_| {
            PlottingError::InvalidInput(format!(
                "GIF height {height} exceeds the format maximum of {} pixels",
                u16::MAX
            ))
        })?;
        if self.width == 0 || self.height == 0 {
            return Err(PlottingError::InvalidInput(
                "GIF dimensions must be greater than zero".into(),
            ));
        }

        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }

        let file = File::create(&self.path)?;
        let writer = BufWriter::new(file);

        let mut encoder = GifEncoderInner::new(
            writer,
            self.width,
            self.height,
            &[], // Global palette (empty, use local per-frame)
        )
        .map_err(gif_error_to_plotting_error)?;

        encoder
            .set_repeat(Repeat::Infinite)
            .map_err(gif_error_to_plotting_error)?;
        self.encoder = Some(encoder);
        self.initialized = true;

        Ok(())
    }

    fn encode_frame(&mut self, rgb_data: &[u8], _timestamp_ms: u64) -> Result<()> {
        if !self.initialized {
            return Err(PlottingError::RenderError(
                "GIF encoder not initialized".into(),
            ));
        }

        let expected_len = self.width as usize * self.height as usize * 3;
        if rgb_data.len() != expected_len {
            return Err(PlottingError::RenderError(format!(
                "Invalid frame data: expected {} bytes, got {}",
                expected_len,
                rgb_data.len()
            )));
        }

        // Compute per-frame delay via cumulative rounding when fps is known,
        // falling back to the uniform frame_delay otherwise.
        let delay = if let Some(fps) = self.fps {
            // GIF stores only the delay as u16. Narrowing the boundaries
            // themselves would saturate after 655.35 seconds of playback.
            let prev_cs = (self.frame_index as f64 * 100.0 / fps).round();
            let next_cs = ((self.frame_index + 1) as f64 * 100.0 / fps).round();
            ((next_cs - prev_cs) as u16).max(1)
        } else {
            self.frame_delay
        };
        self.frame_index += 1;

        let (palette, indices) = self.quantize_frame(rgb_data);

        let frame = Frame {
            width: self.width,
            height: self.height,
            delay,
            palette: Some(palette),
            buffer: std::borrow::Cow::Owned(indices),
            ..Frame::default()
        };

        self.encoder
            .as_mut()
            .unwrap()
            .write_frame(&frame)
            .map_err(gif_error_to_plotting_error)?;

        Ok(())
    }

    fn finalize(self: Box<Self>) -> Result<()> {
        drop(self.encoder);
        Ok(())
    }

    fn set_framerate(&mut self, fps: f64) -> Result<()> {
        if !fps.is_finite() || fps <= 0.0 {
            return Err(PlottingError::InvalidInput(
                "GIF framerate must be finite and greater than zero".into(),
            ));
        }
        self.fps = Some(fps);
        self.frame_delay = ((100.0 / fps).round() as u16).max(1);
        Ok(())
    }

    fn extensions(&self) -> &[&str] {
        &["gif"]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_gif_encoder_creation() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.gif");

        let encoder = GifEncoder::new(&path, Quality::Medium);
        assert!(encoder.is_ok());
    }

    #[test]
    fn test_gif_encoder_with_framerate() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.gif");

        let encoder = GifEncoder::new(&path, Quality::Medium)
            .unwrap()
            .with_framerate(30.0)
            .unwrap();

        assert_eq!(encoder.frame_delay, 3);

        let encoder60 = GifEncoder::new(&path, Quality::Medium)
            .unwrap()
            .with_framerate(60.0)
            .unwrap();

        assert_eq!(encoder60.frame_delay, 2);
    }

    #[test]
    fn test_gif_encoder_rejects_invalid_framerates() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.gif");

        assert!(
            GifEncoder::new(&path, Quality::Medium)
                .unwrap()
                .with_framerate(0.0)
                .is_err()
        );
        assert!(
            GifEncoder::new(&path, Quality::Medium)
                .unwrap()
                .with_framerate(f64::NAN)
                .is_err()
        );
    }

    #[test]
    fn test_gif_encoder_rejects_unrepresentable_dimensions() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.gif");
        let mut encoder = GifEncoder::new(&path, Quality::Medium).unwrap();

        assert!(encoder.init(u16::MAX as u32 + 1, 100).is_err());
        assert!(encoder.init(0, 100).is_err());
    }

    #[test]
    fn test_gif_encoder_init() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.gif");

        let mut encoder = GifEncoder::new(&path, Quality::Medium).unwrap();
        assert!(encoder.init(100, 100).is_ok());
        assert!(encoder.initialized);
    }

    #[test]
    fn test_gif_encoder_double_init() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.gif");

        let mut encoder = GifEncoder::new(&path, Quality::Medium).unwrap();
        encoder.init(100, 100).unwrap();

        let result = encoder.init(100, 100);
        assert!(result.is_err());
    }

    #[test]
    fn test_gif_encoder_encode_without_init() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.gif");

        let mut encoder = GifEncoder::new(&path, Quality::Medium).unwrap();
        let rgb_data = vec![0u8; 100 * 100 * 3];

        let result = encoder.encode_frame(&rgb_data, 0);
        assert!(result.is_err());
    }

    #[test]
    fn test_gif_encoder_full_workflow() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.gif");

        let mut encoder = GifEncoder::new(&path, Quality::Low).unwrap();
        encoder.init(10, 10).unwrap();

        // Create a simple gradient frame
        let rgb_data: Vec<u8> = (0..10 * 10)
            .flat_map(|i| {
                let v = ((i * 255) / 100) as u8;
                vec![v, v, v]
            })
            .collect();

        encoder.encode_frame(&rgb_data, 0).unwrap();
        encoder.encode_frame(&rgb_data, 33).unwrap();

        Box::new(encoder).finalize().unwrap();

        // Verify file was created
        assert!(path.exists());
    }

    #[test]
    fn test_gif_encoder_invalid_frame_size() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.gif");

        let mut encoder = GifEncoder::new(&path, Quality::Medium).unwrap();
        encoder.init(100, 100).unwrap();

        // Wrong size data
        let rgb_data = vec![0u8; 50 * 50 * 3];
        let result = encoder.encode_frame(&rgb_data, 0);
        assert!(result.is_err());
    }

    // ========== GIF timing verification tests ==========

    fn decode_gif_delays(path: &std::path::Path) -> Vec<u16> {
        let file = std::fs::File::open(path).unwrap();
        let mut decoder = gif::DecodeOptions::new();
        decoder.set_color_output(gif::ColorOutput::RGBA);
        let mut reader = decoder.read_info(file).unwrap();
        let mut delays = Vec::new();
        while let Some(frame) = reader.read_next_frame().unwrap() {
            delays.push(frame.delay);
        }
        delays
    }

    #[test]
    fn gif_frame_delays_follow_rate_even_after_eleven_minutes() {
        let dir = tempdir().unwrap();
        for (fps, delay) in [(10, 10), (25, 4), (50, 2)] {
            let path = dir.path().join(format!("{fps}fps.gif"));
            let mut encoder = GifEncoder::new(&path, Quality::Low)
                .unwrap()
                .with_framerate(fps as f64)
                .unwrap();
            encoder.init(2, 2).unwrap();
            encoder.frame_index = fps * 660;
            for _ in 0..3 {
                encoder.encode_frame(&[128; 12], 0).unwrap();
            }
            Box::new(encoder).finalize().unwrap();
            assert_eq!(decode_gif_delays(&path), [delay; 3]);
        }
    }

    #[test]
    fn gif_30fps_uses_cumulative_rounding_for_correct_total_duration() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("30fps.gif");

        let mut encoder = GifEncoder::new(&path, Quality::Low).unwrap();
        encoder.set_framerate(30.0).unwrap();
        encoder.init(2, 2).unwrap();

        let rgb = [128u8; 2 * 2 * 3];
        for _ in 0..6 {
            encoder.encode_frame(&rgb, 0).unwrap();
        }
        Box::new(encoder).finalize().unwrap();

        let delays = decode_gif_delays(&path);
        assert_eq!(delays.len(), 6);
        // Cumulative boundaries: 0, 3, 7, 10, 13, 17, 20
        // Per-frame delays: 3, 4, 3, 3, 4, 3
        assert_eq!(delays, vec![3, 4, 3, 3, 4, 3]);
        // Total: 20 cs = 200 ms, exactly 6/30 seconds
        let total: u16 = delays.iter().sum();
        assert_eq!(total, 20);
    }

    #[test]
    fn gif_30fps_long_sequence_maintains_accurate_total() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("30fps_long.gif");

        let mut encoder = GifEncoder::new(&path, Quality::Low).unwrap();
        encoder.set_framerate(30.0).unwrap();
        encoder.init(2, 2).unwrap();

        let rgb = [128u8; 2 * 2 * 3];
        let n = 90;
        for _ in 0..n {
            encoder.encode_frame(&rgb, 0).unwrap();
        }
        Box::new(encoder).finalize().unwrap();

        let delays = decode_gif_delays(&path);
        assert_eq!(delays.len(), n);
        let total: u16 = delays.iter().sum();
        // 90 frames at 30 fps = 3.0 s = 300 cs
        assert_eq!(total, 300);
    }

    #[test]
    fn gif_without_set_framerate_uses_default_uniform_delay() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("default.gif");

        let mut encoder = GifEncoder::new(&path, Quality::Low).unwrap();
        // No set_framerate call — uses default frame_delay of 3
        encoder.init(2, 2).unwrap();

        let rgb = [128u8; 2 * 2 * 3];
        for _ in 0..3 {
            encoder.encode_frame(&rgb, 0).unwrap();
        }
        Box::new(encoder).finalize().unwrap();

        let delays = decode_gif_delays(&path);
        assert_eq!(delays, vec![3, 3, 3]);
    }

    #[test]
    fn gif_decoded_pixels_approximate_input() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("pixels.gif");

        let mut encoder = GifEncoder::new(&path, Quality::High).unwrap();
        encoder.set_framerate(10.0).unwrap();
        encoder.init(2, 2).unwrap();

        // Solid red frame
        let rgb: Vec<u8> = [255, 0, 0].repeat(4);
        encoder.encode_frame(&rgb, 0).unwrap();
        Box::new(encoder).finalize().unwrap();

        // Decode and verify pixels are approximately red
        let file = std::fs::File::open(&path).unwrap();
        let mut decoder = gif::DecodeOptions::new();
        decoder.set_color_output(gif::ColorOutput::RGBA);
        let mut reader = decoder.read_info(file).unwrap();
        let frame = reader.read_next_frame().unwrap().unwrap();
        assert_eq!(frame.buffer.len(), 2 * 2 * 4);
        for pixel in frame.buffer.as_chunks::<4>().0 {
            // R channel should be high, G and B low after quantization
            assert!(pixel[0] > 200, "red channel too low: {}", pixel[0]);
            assert!(pixel[1] < 55, "green channel too high: {}", pixel[1]);
            assert!(pixel[2] < 55, "blue channel too high: {}", pixel[2]);
        }
    }
}
