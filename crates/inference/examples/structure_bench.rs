use std::time::Instant;

use serde_json::json;
use sha2::{Digest, Sha256};
use supernova_evidence::{EvidenceFrame, EvidenceSnapshot, FrameId};
use supernova_inference::{
    AccessibilityNode, AccessibilitySnapshot, ENGINE_VERSION, ObservedFrame,
    ObservedStructureEngine, PixelRect,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let options = Options::parse()?;
    let (evidence, snapshot, pixels) = fixture(&options);
    let engine = ObservedStructureEngine;

    for _ in 0..options.warmup {
        engine.build_with_assets(&evidence, &snapshot, &pixels)?;
    }

    let mut samples = Vec::with_capacity(options.iterations);
    let mut asset_count = 0;
    let mut asset_bytes = 0;
    for _ in 0..options.iterations {
        let started = Instant::now();
        let result = engine.build_with_assets(&evidence, &snapshot, &pixels)?;
        samples.push(started.elapsed().as_secs_f64() * 1_000.0);
        asset_count = result.assets.len();
        asset_bytes = result.assets.values().map(Vec::len).sum();
    }
    samples.sort_by(f64::total_cmp);
    let report = json!({
        "benchmark": "supernova-structure-engine-warm-lower-bound",
        "engine_version": ENGINE_VERSION,
        "provider_version": snapshot.provider_version,
        "platform": std::env::consts::OS,
        "architecture": std::env::consts::ARCH,
        "width": options.width,
        "height": options.height,
        "nodes": options.nodes,
        "iterations": options.iterations,
        "warmup": options.warmup,
        "input_hash": frame_hash(options.width, options.height, pixels.pixels()),
        "asset_count": asset_count,
        "asset_bytes": asset_bytes,
        "p50_ms": percentile(&samples, 0.50),
        "p95_ms": percentile(&samples, 0.95),
        "p99_ms": percentile(&samples, 0.99),
        "max_ms": samples.last().copied().unwrap_or_default(),
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

struct Options {
    width: u32,
    height: u32,
    nodes: usize,
    iterations: usize,
    warmup: usize,
}

impl Options {
    fn parse() -> Result<Self, String> {
        let mut options = Self {
            width: 1440,
            height: 900,
            nodes: 128,
            iterations: 30,
            warmup: 5,
        };
        let mut arguments = std::env::args().skip(1);
        while let Some(argument) = arguments.next() {
            let value = arguments
                .next()
                .ok_or_else(|| format!("missing value for {argument}"))?;
            match argument.as_str() {
                "--width" => options.width = parse(value, &argument)?,
                "--height" => options.height = parse(value, &argument)?,
                "--nodes" => options.nodes = parse(value, &argument)?,
                "--iterations" => options.iterations = parse(value, &argument)?,
                "--warmup" => options.warmup = parse(value, &argument)?,
                _ => return Err(format!("unknown argument: {argument}")),
            }
        }
        if options.width == 0
            || options.height == 0
            || options.nodes == 0
            || options.nodes > supernova_inference::MAX_ACCESSIBILITY_NODES
            || options.iterations == 0
        {
            return Err("benchmark dimensions, nodes and iterations are out of range".into());
        }
        Ok(options)
    }
}

fn parse<T: std::str::FromStr>(value: String, name: &str) -> Result<T, String> {
    value
        .parse()
        .map_err(|_| format!("invalid value for {name}: {value}"))
}

fn fixture(options: &Options) -> (EvidenceSnapshot, AccessibilitySnapshot, ObservedFrame) {
    let frame_id = FrameId::new("bench-frame").unwrap();
    let mut rgba = vec![24u8; options.width as usize * options.height as usize * 4];
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel[3] = 255;
    }

    let columns = (options.nodes as f64).sqrt().ceil() as usize;
    let rows = options.nodes.div_ceil(columns);
    let cell_width = options.width as f64 / columns as f64;
    let cell_height = options.height as f64 / rows as f64;
    let margin = (cell_width.min(cell_height) * 0.08).max(1.0);
    let mut nodes = Vec::with_capacity(options.nodes);
    for index in 0..options.nodes {
        let column = index % columns;
        let row = index / columns;
        let x = column as f64 * cell_width + margin;
        let y = row as f64 * cell_height + margin;
        let width = (cell_width - 2.0 * margin).max(1.0);
        let height = (cell_height - 2.0 * margin).max(1.0);
        fill_white(&mut rgba, options.width, x, y, width, height);
        nodes.push(AccessibilityNode {
            stable_id: format!("node-{index}"),
            parent_id: None,
            role: if index % 3 == 0 { "button" } else { "text" }.into(),
            label: Some(format!("Node {index}")),
            state: Some("enabled".into()),
            pixel_bbox: PixelRect {
                x,
                y,
                width,
                height,
            },
            z_index: index as i64,
            visible: true,
        });
    }
    let hash = frame_hash(options.width, options.height, &rgba);
    let frame = EvidenceFrame {
        frame_id: frame_id.clone(),
        captured_at_ms: 10,
        width: options.width,
        height: options.height,
        scale: 1.0,
        display_id: "bench-display".into(),
        source_window: None,
        frame_hash: hash,
        asset_ref: "frames/bench-frame.rgba".into(),
    };
    let evidence = EvidenceSnapshot::freeze(frame_id.clone(), vec![frame], 20, "bench/v1").unwrap();
    let snapshot = AccessibilitySnapshot {
        evidence_id: evidence.evidence_id().clone(),
        frame_id: frame_id.clone(),
        captured_at_ms: 10,
        provider_version: "synthetic-grid/v1".into(),
        nodes,
        inaccessible_regions: Vec::new(),
    };
    let pixels = ObservedFrame::from_rgba(frame_id, options.width, options.height, rgba).unwrap();
    (evidence, snapshot, pixels)
}

fn fill_white(rgba: &mut [u8], width: u32, x: f64, y: f64, region_width: f64, region_height: f64) {
    let left = x.floor().max(0.0) as usize;
    let top = y.floor().max(0.0) as usize;
    let right = ((x + region_width).ceil() as usize).min(width as usize);
    let bottom = (y + region_height).ceil() as usize;
    for row in top..bottom {
        for column in left..right {
            let offset = (row * width as usize + column) * 4;
            rgba[offset..offset + 4].copy_from_slice(&[245, 245, 245, 255]);
        }
    }
}

fn frame_hash(width: u32, height: u32, pixels: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(width.to_le_bytes());
    hash.update(height.to_le_bytes());
    hash.update(pixels);
    hex::encode(hash.finalize())
}

fn percentile(sorted: &[f64], percentile: f64) -> f64 {
    let index = ((sorted.len() - 1) as f64 * percentile).round() as usize;
    sorted[index]
}
