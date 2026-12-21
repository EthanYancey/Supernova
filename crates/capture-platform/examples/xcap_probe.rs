use std::thread;
use std::time::{Duration, Instant};

use supernova_capture::{CaptureController, CapturePolicy, CaptureState, PrivacyPolicy};
use supernova_capture_platform::XcapWindowBackend;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let backend = XcapWindowBackend::new();
    let mut controller =
        CaptureController::new(CapturePolicy::default(), PrivacyPolicy::default(), backend)?;
    let started = Instant::now();

    for _ in 0..40 {
        let now_ms = started.elapsed().as_millis() as u64;
        println!("poll={:?}", controller.poll(now_ms)?);
        if !matches!(
            controller.status().state(),
            CaptureState::Watching | CaptureState::Ready
        ) {
            println!("capture blocked or paused: {:?}", controller.status());
            break;
        }
        thread::sleep(Duration::from_millis(125));
    }

    let frozen = controller.freeze(started.elapsed().as_millis() as u64);
    println!("status={}", controller.status());
    match frozen {
        Ok(frozen) => println!(
            "frozen evidence={} frames={}",
            frozen.evidence.evidence_id(),
            frozen.frames.len()
        ),
        Err(error) => println!("freeze skipped: {error}"),
    }
    Ok(())
}
