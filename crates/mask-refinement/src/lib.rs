use std::io::Cursor;

use png::{BitDepth, ColorType, Decoder, Encoder};
use serde::{Deserialize, Serialize};
use supernova_model::Provenance;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaskRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RefinedMaskWire", into = "RefinedMaskWire")]
pub struct RefinedMask {
    source_ref: String,
    width: u32,
    height: u32,
    base_alpha: Vec<u8>,
    alpha: Vec<u8>,
    provenance: Provenance,
}

#[derive(Serialize, Deserialize)]
struct RefinedMaskWire {
    source_ref: String,
    width: u32,
    height: u32,
    base_alpha: Vec<u8>,
    alpha: Vec<u8>,
    provenance: Provenance,
}

impl TryFrom<RefinedMaskWire> for RefinedMask {
    type Error = MaskRefinementError;

    fn try_from(wire: RefinedMaskWire) -> Result<Self, Self::Error> {
        let mask = Self {
            source_ref: wire.source_ref,
            width: wire.width,
            height: wire.height,
            base_alpha: wire.base_alpha,
            alpha: wire.alpha,
            provenance: wire.provenance,
        };
        mask.validate()?;
        Ok(mask)
    }
}

impl From<RefinedMask> for RefinedMaskWire {
    fn from(mask: RefinedMask) -> Self {
        Self {
            source_ref: mask.source_ref,
            width: mask.width,
            height: mask.height,
            base_alpha: mask.base_alpha,
            alpha: mask.alpha,
            provenance: mask.provenance,
        }
    }
}

impl RefinedMask {
    pub fn from_alpha(
        source_ref: impl Into<String>,
        width: u32,
        height: u32,
        alpha: Vec<u8>,
    ) -> Result<Self, MaskRefinementError> {
        let mask = Self {
            source_ref: source_ref.into(),
            width,
            height,
            base_alpha: alpha.clone(),
            alpha,
            provenance: Provenance::UserProvided,
        };
        mask.validate()?;
        Ok(mask)
    }

    pub fn from_grayscale_png(
        source_ref: impl Into<String>,
        bytes: &[u8],
    ) -> Result<Self, MaskRefinementError> {
        let mut decoder = Decoder::new(Cursor::new(bytes));
        decoder.set_transformations(png::Transformations::EXPAND);
        let mut reader = decoder
            .read_info()
            .map_err(|error| MaskRefinementError::InvalidPng(error.to_string()))?;
        if reader.output_color_type() != (ColorType::Grayscale, BitDepth::Eight) {
            return Err(MaskRefinementError::UnsupportedPng);
        }
        let size = reader
            .output_buffer_size()
            .ok_or(MaskRefinementError::InvalidDimensions)?;
        let mut output = vec![0; size];
        let frame = reader
            .next_frame(&mut output)
            .map_err(|error| MaskRefinementError::InvalidPng(error.to_string()))?;
        output.truncate(frame.buffer_size());
        Self::from_alpha(source_ref, frame.width, frame.height, output)
    }

    pub fn to_grayscale_png(&self) -> Result<Vec<u8>, MaskRefinementError> {
        let mut output = Vec::new();
        {
            let mut encoder = Encoder::new(&mut output, self.width, self.height);
            encoder.set_color(ColorType::Grayscale);
            encoder.set_depth(BitDepth::Eight);
            let mut writer = encoder
                .write_header()
                .map_err(|error| MaskRefinementError::InvalidPng(error.to_string()))?;
            writer
                .write_image_data(&self.alpha)
                .map_err(|error| MaskRefinementError::InvalidPng(error.to_string()))?;
        }
        Ok(output)
    }

    pub fn source_ref(&self) -> &str {
        &self.source_ref
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn base_alpha(&self) -> &[u8] {
        &self.base_alpha
    }

    pub fn alpha(&self) -> &[u8] {
        &self.alpha
    }

    pub fn provenance(&self) -> Provenance {
        self.provenance
    }

    pub fn changed_pixels(&self) -> usize {
        self.alpha
            .iter()
            .zip(&self.base_alpha)
            .filter(|(edited, base)| edited != base)
            .count()
    }

    pub fn set_alpha(&mut self, x: u32, y: u32, value: u8) -> Result<(), MaskRefinementError> {
        if x >= self.width || y >= self.height {
            return Err(MaskRefinementError::OutOfBounds);
        }
        self.alpha[alpha_index(self.width, x, y)] = value;
        Ok(())
    }

    pub fn fill_rect(&mut self, rect: MaskRect, value: u8) -> Result<(), MaskRefinementError> {
        let right = rect
            .x
            .checked_add(rect.width)
            .ok_or(MaskRefinementError::OutOfBounds)?;
        let bottom = rect
            .y
            .checked_add(rect.height)
            .ok_or(MaskRefinementError::OutOfBounds)?;
        if rect.width == 0 || rect.height == 0 || right > self.width || bottom > self.height {
            return Err(MaskRefinementError::OutOfBounds);
        }
        for y in rect.y..bottom {
            let start = alpha_index(self.width, rect.x, y);
            self.alpha[start..start + rect.width as usize].fill(value);
        }
        Ok(())
    }

    fn validate(&self) -> Result<(), MaskRefinementError> {
        if self.source_ref.trim().is_empty() {
            return Err(MaskRefinementError::EmptySourceRef);
        }
        if self.width == 0 || self.height == 0 {
            return Err(MaskRefinementError::InvalidDimensions);
        }
        if self.provenance != Provenance::UserProvided {
            return Err(MaskRefinementError::InvalidProvenance);
        }
        let expected = (self.width as usize)
            .checked_mul(self.height as usize)
            .ok_or(MaskRefinementError::InvalidDimensions)?;
        if self.base_alpha.len() != expected || self.alpha.len() != expected {
            return Err(MaskRefinementError::LengthMismatch);
        }
        Ok(())
    }
}

fn alpha_index(width: u32, x: u32, y: u32) -> usize {
    y as usize * width as usize + x as usize
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum MaskRefinementError {
    #[error("mask refinement requires a non-empty source reference")]
    EmptySourceRef,
    #[error("mask dimensions must be non-zero and fit in memory")]
    InvalidDimensions,
    #[error("mask alpha length does not match dimensions")]
    LengthMismatch,
    #[error("mask coordinates or rectangle are outside the mask")]
    OutOfBounds,
    #[error("refined mask provenance must be user_provided")]
    InvalidProvenance,
    #[error("mask must be an 8-bit grayscale PNG")]
    UnsupportedPng,
    #[error("invalid mask PNG: {0}")]
    InvalidPng(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refines_only_derived_alpha_and_preserves_base() {
        let mut mask =
            RefinedMask::from_alpha("mask://node", 3, 2, vec![0, 255, 255, 0, 255, 0]).unwrap();
        let base = mask.base_alpha().to_vec();
        mask.set_alpha(0, 0, 255).unwrap();
        mask.fill_rect(
            MaskRect {
                x: 1,
                y: 1,
                width: 2,
                height: 1,
            },
            0,
        )
        .unwrap();
        assert_eq!(mask.base_alpha(), base);
        assert_eq!(mask.alpha(), &[255, 255, 255, 0, 0, 0]);
        assert_eq!(mask.changed_pixels(), 2);
        assert_eq!(mask.provenance(), Provenance::UserProvided);
    }

    #[test]
    fn rejects_out_of_bounds_and_zero_sized_rectangles() {
        let mut mask = RefinedMask::from_alpha("mask://node", 2, 2, vec![255; 4]).unwrap();
        assert_eq!(
            mask.set_alpha(2, 0, 0),
            Err(MaskRefinementError::OutOfBounds)
        );
        assert_eq!(
            mask.fill_rect(
                MaskRect {
                    x: 1,
                    y: 1,
                    width: 2,
                    height: 1
                },
                0
            ),
            Err(MaskRefinementError::OutOfBounds)
        );
        assert_eq!(
            mask.fill_rect(
                MaskRect {
                    x: 0,
                    y: 0,
                    width: 0,
                    height: 1
                },
                0
            ),
            Err(MaskRefinementError::OutOfBounds)
        );
        assert_eq!(mask.alpha(), &[255; 4]);
    }

    #[test]
    fn alpha_index_does_not_overflow_u32_for_large_masks() {
        let index = alpha_index(100_000, 73, 50_000);
        assert_eq!(index, 5_000_000_073usize);
    }

    #[test]
    fn grayscale_png_roundtrips_and_rejects_tampered_wire_data() {
        let mut base = RefinedMask::from_alpha("mask://region", 2, 1, vec![20, 220]).unwrap();
        let bytes = base.to_grayscale_png().unwrap();
        let decoded = RefinedMask::from_grayscale_png("mask://region", &bytes).unwrap();
        assert_eq!(decoded.alpha(), &[20, 220]);
        base.set_alpha(0, 0, 0).unwrap();
        assert_eq!(base.alpha(), &[0, 220]);

        let mut wire: RefinedMaskWire = base.clone().into();
        wire.provenance = Provenance::Observed;
        assert!(
            serde_json::from_value::<RefinedMask>(serde_json::to_value(wire).unwrap()).is_err()
        );

        let mut wire: RefinedMaskWire = base.into();
        wire.alpha.pop();
        assert!(
            serde_json::from_value::<RefinedMask>(serde_json::to_value(wire).unwrap()).is_err()
        );
    }
}
