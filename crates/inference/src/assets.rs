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
        let prefix = asset_prefix("node", &node.target_id);
        let crop_ref = format!("assets/crops/{prefix}.png");
        let mask_ref = format!("assets/masks/{prefix}.png");
        assets.insert(crop_ref.clone(), encode_crop(frame, rect)?);
        assets.insert(mask_ref.clone(), encode_mask(rect.width, rect.height)?);
        node.crop_ref = crop_ref;
        node.mask_ref = mask_ref;
    }
    for unknown in structure.unknowns.values_mut() {
        let rect = pixel_rect(unknown.bbox, frame)?;
        let prefix = asset_prefix("unknown", &unknown.unknown_id);
        let mask_ref = format!("assets/masks/{prefix}.png");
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

fn asset_prefix(kind: &str, id: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(kind.as_bytes());
    hash.update([0]);
    hash.update(id.as_bytes());
    hex::encode(hash.finalize())
}
