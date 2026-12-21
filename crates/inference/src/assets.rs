use std::collections::BTreeMap;

use sha2::{Digest, Sha256};
use supernova_structure::{NormalizedRect, ObservedStructure};

use crate::{InferenceError, ObservedFrame};

pub(crate) fn attach_rect_assets(
    structure: &mut ObservedStructure,
    frame: &ObservedFrame,
) -> Result<BTreeMap<String, Vec<u8>>, InferenceError> {
    if frame.frame_id != structure.primary_frame_id
        || frame.pixels().len() != frame.width as usize * frame.height as usize * 4
    {
        return Err(InferenceError::PixelFrameMismatch);
    }

    let mut assets = BTreeMap::new();
    for node in structure.nodes.values_mut() {
        let rect = pixel_rect(node.bbox, frame)?;
        let prefix = asset_prefix(
            structure.evidence_id.as_str(),
            structure.primary_frame_id.as_str(),
            "node",
            &node.target_id,
        );
        let crop_ref = format!("assets/crops/{prefix}.png");
        let mask_ref = format!("assets/masks/contrast-v1/{prefix}.png");
        assets.insert(crop_ref.clone(), encode_crop(frame, rect)?);
        assets.insert(mask_ref.clone(), encode_node_mask(frame, rect)?);
        node.crop_ref = crop_ref;
        node.mask_ref = mask_ref;
    }
    for unknown in structure.unknowns.values_mut() {
        let rect = pixel_rect(unknown.bbox, frame)?;
        let prefix = asset_prefix(
            structure.evidence_id.as_str(),
            structure.primary_frame_id.as_str(),
            "unknown",
            &unknown.unknown_id,
        );
        let mask_ref = format!("assets/masks/region-v1/{prefix}.png");
        assets.insert(mask_ref.clone(), encode_mask(rect.width, rect.height)?);
        unknown.mask_ref = mask_ref;
    }
    Ok(assets)
}

#[derive(Clone, Copy)]
struct PixelRegion {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

fn pixel_rect(bbox: NormalizedRect, frame: &ObservedFrame) -> Result<PixelRegion, InferenceError> {
    let x = (bbox.x_min * frame.width as f64)
        .floor()
        .clamp(0.0, frame.width as f64) as u32;
    let y = (bbox.y_min * frame.height as f64)
        .floor()
        .clamp(0.0, frame.height as f64) as u32;
    let right = (bbox.x_max * frame.width as f64)
        .ceil()
        .clamp(0.0, frame.width as f64) as u32;
    let bottom = (bbox.y_max * frame.height as f64)
        .ceil()
        .clamp(0.0, frame.height as f64) as u32;
    if right <= x || bottom <= y {
        return Err(InferenceError::PixelFrameMismatch);
    }
    Ok(PixelRegion {
        x,
        y,
        width: right - x,
        height: bottom - y,
    })
}

fn encode_crop(frame: &ObservedFrame, region: PixelRegion) -> Result<Vec<u8>, InferenceError> {
    let stride = frame.width as usize * 4;
    let mut output = Vec::with_capacity(region.width as usize * region.height as usize * 4);
    for row in region.y..region.y + region.height {
        let start = row as usize * stride + region.x as usize * 4;
        let end = start + region.width as usize * 4;
        output.extend_from_slice(&frame.pixels()[start..end]);
    }
    encode_png(region.width, region.height, png::ColorType::Rgba, &output)
}

fn encode_mask(width: u32, height: u32) -> Result<Vec<u8>, InferenceError> {
    let data = vec![255u8; width as usize * height as usize];
    encode_png(width, height, png::ColorType::Grayscale, &data)
}

fn encode_node_mask(frame: &ObservedFrame, region: PixelRegion) -> Result<Vec<u8>, InferenceError> {
    let mask = foreground_mask(frame, region);
    encode_png(
        region.width,
        region.height,
        png::ColorType::Grayscale,
        &mask,
    )
}

fn foreground_mask(frame: &ObservedFrame, region: PixelRegion) -> Vec<u8> {
    let background = border_average(frame, region);
    let mut mask = vec![0u8; region.width as usize * region.height as usize];
    let mut foreground_count = 0usize;
    let stride = frame.width as usize * 4;
    for local_y in 0..region.height {
        let row = (region.y + local_y) as usize;
        for local_x in 0..region.width {
            let x = (region.x + local_x) as usize;
            let offset = row * stride + x * 4;
            let pixel = &frame.pixels()[offset..offset + 4];
            let distance = pixel
                .iter()
                .zip(background)
                .map(|(left, right)| {
                    let delta = *left as i32 - right as i32;
                    delta * delta
                })
                .sum::<i32>();
            if distance >= 24 * 24 * 4 {
                mask[local_y as usize * region.width as usize + local_x as usize] = 255;
                foreground_count += 1;
            }
        }
    }
    if foreground_count == 0 {
        mask.fill(255);
    }
    mask
}

fn border_average(frame: &ObservedFrame, region: PixelRegion) -> [u8; 4] {
    let stride = frame.width as usize * 4;
    let mut sum = [0u32; 4];
    let mut count = 0u32;
    for local_y in 0..region.height {
        for local_x in 0..region.width {
            if local_y != 0
                && local_y + 1 != region.height
                && local_x != 0
                && local_x + 1 != region.width
            {
                continue;
            }
            let x = (region.x + local_x) as usize;
            let y = (region.y + local_y) as usize;
            let offset = y * stride + x * 4;
            for (channel, total) in sum.iter_mut().enumerate() {
                *total += frame.pixels()[offset + channel] as u32;
            }
            count += 1;
        }
    }
    sum.map(|total| (total / count.max(1)) as u8)
}

fn encode_png(
    width: u32,
    height: u32,
    color: png::ColorType,
    data: &[u8],
) -> Result<Vec<u8>, InferenceError> {
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut output, width, height);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_color(color);
        let mut writer = encoder
            .write_header()
            .map_err(|_| InferenceError::AssetEncoding)?;
        writer
            .write_image_data(data)
            .map_err(|_| InferenceError::AssetEncoding)?;
    }
    Ok(output)
}

fn asset_prefix(evidence_id: &str, frame_id: &str, kind: &str, id: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(evidence_id.as_bytes());
    hash.update([0]);
    hash.update(frame_id.as_bytes());
    hash.update([0]);
    hash.update(kind.as_bytes());
    hash.update([0]);
    hash.update(id.as_bytes());
    hex::encode(hash.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use supernova_evidence::FrameId;

    #[test]
    fn contrast_mask_removes_background_and_falls_back_when_uniform() {
        let width = 4;
        let height = 3;
        let mut pixels = vec![0u8; width * height * 4];
        for x in 1..3 {
            for y in 1..2 {
                let offset = (y * width + x) * 4;
                pixels[offset..offset + 4].fill(255);
            }
        }
        let frame = ObservedFrame::from_rgba(
            FrameId::new("frame-1").unwrap(),
            width as u32,
            height as u32,
            pixels,
        )
        .unwrap();
        let region = PixelRegion {
            x: 0,
            y: 0,
            width: width as u32,
            height: height as u32,
        };
        let mask = foreground_mask(&frame, region);
        assert_eq!(mask.iter().filter(|value| **value == 255).count(), 2);
        assert_eq!(mask.iter().filter(|value| **value == 0).count(), 10);

        let uniform = ObservedFrame::from_rgba(
            FrameId::new("frame-2").unwrap(),
            width as u32,
            height as u32,
            vec![7u8; width * height * 4],
        )
        .unwrap();
        assert!(
            foreground_mask(&uniform, region)
                .iter()
                .all(|value| *value == 255)
        );
    }
}
