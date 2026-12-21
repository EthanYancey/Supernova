use std::collections::{BTreeMap, BTreeSet, VecDeque};

use supernova_structure::NormalizedRect;

use crate::ObservedFrame;

const CELL_SIZE: u32 = 16;
const MAX_REGIONS: usize = 32;
const SIGNAL_THRESHOLD: f64 = 0.10;

pub(crate) struct FallbackRegion {
    pub bbox: NormalizedRect,
    pub region_id: String,
    pub confidence: f64,
}

pub(crate) fn detect_regions(
    frame: &ObservedFrame,
    blocked: &[NormalizedRect],
) -> Vec<FallbackRegion> {
    if frame.width == 0 || frame.height == 0 {
        return Vec::new();
    }
    let background = background_color(frame);
    let columns = frame.width.div_ceil(CELL_SIZE);
    let rows = frame.height.div_ceil(CELL_SIZE);
    let mut signals = BTreeMap::new();
    for cell_y in 0..rows {
        for cell_x in 0..columns {
            if is_blocked(cell_x, cell_y, frame, blocked) {
                continue;
            }
            if let Some(strength) = cell_signal(frame, cell_x, cell_y, background)
                && strength >= SIGNAL_THRESHOLD
            {
                signals.insert((cell_x, cell_y), strength);
            }
        }
    }

    let mut remaining: BTreeSet<(u32, u32)> = signals.keys().copied().collect();
    let mut components = Vec::new();
    while let Some(start) = remaining.pop_first() {
        let mut queue = VecDeque::from([start]);
        let mut cells = Vec::new();
        let mut strength_sum = 0.0;
        while let Some((x, y)) = queue.pop_front() {
            cells.push((x, y));
            strength_sum += signals.get(&(x, y)).copied().unwrap_or_default();
            let neighbors = [
                x.checked_sub(1).map(|x| (x, y)),
                (x + 1 < columns).then_some((x + 1, y)),
                y.checked_sub(1).map(|y| (x, y)),
                (y + 1 < rows).then_some((x, y + 1)),
            ];
            for neighbor in neighbors.into_iter().flatten() {
                if remaining.remove(&neighbor) {
                    queue.push_back(neighbor);
                }
            }
        }
        let min_x = cells.iter().map(|(x, _)| *x).min().unwrap_or(start.0);
        let max_x = cells.iter().map(|(x, _)| *x).max().unwrap_or(start.0);
        let min_y = cells.iter().map(|(_, y)| *y).min().unwrap_or(start.1);
        let max_y = cells.iter().map(|(_, y)| *y).max().unwrap_or(start.1);
        components.push(Component {
            cells: cells.len(),
            min_x,
            min_y,
            max_x,
            max_y,
            confidence: (strength_sum / cells.len() as f64).clamp(0.01, 0.99),
        });
    }
    components.sort_by(|left, right| {
        right
            .cells
            .cmp(&left.cells)
            .then_with(|| left.min_y.cmp(&right.min_y))
            .then_with(|| left.min_x.cmp(&right.min_x))
    });
    components.truncate(MAX_REGIONS);
    components
        .into_iter()
        .filter_map(|component| region(component, frame))
        .collect()
}

struct Component {
    cells: usize,
    min_x: u32,
    min_y: u32,
    max_x: u32,
    max_y: u32,
    confidence: f64,
}

fn region(component: Component, frame: &ObservedFrame) -> Option<FallbackRegion> {
    let x_min = (component.min_x * CELL_SIZE).min(frame.width) as f64 / frame.width as f64;
    let y_min = (component.min_y * CELL_SIZE).min(frame.height) as f64 / frame.height as f64;
    let x_max = ((component.max_x + 1) * CELL_SIZE).min(frame.width) as f64 / frame.width as f64;
    let y_max = ((component.max_y + 1) * CELL_SIZE).min(frame.height) as f64 / frame.height as f64;
    let bbox = NormalizedRect::new(x_min, y_min, x_max, y_max).ok()?;
    Some(FallbackRegion {
        bbox,
        region_id: format!(
            "pixel:{}:{}:{}:{}",
            component.min_x, component.min_y, component.max_x, component.max_y
        ),
        confidence: component.confidence,
    })
}

fn is_blocked(cell_x: u32, cell_y: u32, frame: &ObservedFrame, blocked: &[NormalizedRect]) -> bool {
    let x_min = (cell_x * CELL_SIZE).min(frame.width) as f64 / frame.width as f64;
    let y_min = (cell_y * CELL_SIZE).min(frame.height) as f64 / frame.height as f64;
    let x_max = ((cell_x + 1) * CELL_SIZE).min(frame.width) as f64 / frame.width as f64;
    let y_max = ((cell_y + 1) * CELL_SIZE).min(frame.height) as f64 / frame.height as f64;
    blocked.iter().any(|bbox| {
        x_min < bbox.x_max && x_max > bbox.x_min && y_min < bbox.y_max && y_max > bbox.y_min
    })
}

fn cell_signal(
    frame: &ObservedFrame,
    cell_x: u32,
    cell_y: u32,
    background: [f64; 4],
) -> Option<f64> {
    let left = cell_x * CELL_SIZE;
    let top = cell_y * CELL_SIZE;
    let right = (left + CELL_SIZE).min(frame.width);
    let bottom = (top + CELL_SIZE).min(frame.height);
    if right <= left || bottom <= top {
        return None;
    }
    let mut sum = [0u64; 4];
    let mut count = 0u64;
    let stride = frame.width as usize * 4;
    for y in top..bottom {
        for x in left..right {
            let offset = y as usize * stride + x as usize * 4;
            for (channel, total) in sum.iter_mut().enumerate() {
                *total += frame.pixels()[offset + channel] as u64;
            }
            count += 1;
        }
    }
    if count == 0 {
        return None;
    }
    let mean = sum.map(|value| value as f64 / count as f64);
    let mean_distance = color_distance(mean, background);
    let mut spread: f64 = 0.0;
    for y in top..bottom {
        for x in left..right {
            let offset = y as usize * stride + x as usize * 4;
            let pixel = [
                frame.pixels()[offset] as f64,
                frame.pixels()[offset + 1] as f64,
                frame.pixels()[offset + 2] as f64,
                frame.pixels()[offset + 3] as f64,
            ];
            spread = spread.max(color_distance(pixel, mean));
        }
    }
    Some((mean_distance.max(spread) / (255.0 * 2.0)).clamp(0.0, 1.0))
}

fn background_color(frame: &ObservedFrame) -> [f64; 4] {
    let total = frame.width as usize * frame.height as usize;
    let sample_every = (total / 4096).max(1);
    let mut counts = BTreeMap::<[u8; 4], usize>::new();
    for index in (0..total).step_by(sample_every) {
        let offset = index * 4;
        if offset + 4 > frame.pixels().len() {
            break;
        }
        let pixel = [
            frame.pixels()[offset] >> 4,
            frame.pixels()[offset + 1] >> 4,
            frame.pixels()[offset + 2] >> 4,
            frame.pixels()[offset + 3] >> 4,
        ];
        *counts.entry(pixel).or_default() += 1;
    }
    let dominant = counts
        .into_iter()
        .max_by(|(left_key, left_count), (right_key, right_count)| {
            left_count
                .cmp(right_count)
                .then_with(|| right_key.cmp(left_key))
        })
        .map(|(pixel, _)| pixel)
        .unwrap_or([0, 0, 0, 0]);
    dominant.map(|value| value as f64 * 16.0 + 8.0)
}

fn color_distance(left: [f64; 4], right: [f64; 4]) -> f64 {
    left.into_iter()
        .zip(right)
        .map(|(left, right)| (left - right).powi(2))
        .sum::<f64>()
        .sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use supernova_evidence::FrameId;

    #[test]
    fn detects_uncovered_visual_region_and_respects_blocked_areas() {
        let frame = ObservedFrame::from_rgba(
            FrameId::new("frame").unwrap(),
            64,
            32,
            bright_block(64, 32, 32, 8, 24, 16),
        )
        .unwrap();
        let regions = detect_regions(&frame, &[]);
        assert_eq!(regions.len(), 1);
        assert!(regions[0].bbox.x_min <= 0.5);
        assert!(regions[0].bbox.x_max >= 0.8);
        let blocked = [NormalizedRect::new(0.0, 0.0, 1.0, 1.0).unwrap()];
        assert!(detect_regions(&frame, &blocked).is_empty());
    }

    fn bright_block(
        width: u32,
        height: u32,
        x: u32,
        y: u32,
        block_width: u32,
        block_height: u32,
    ) -> Vec<u8> {
        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
        for row in y..y + block_height {
            for column in x..x + block_width {
                let offset = (row * width + column) as usize * 4;
                pixels[offset..offset + 4].copy_from_slice(&[240, 240, 240, 255]);
            }
        }
        pixels
    }
}
