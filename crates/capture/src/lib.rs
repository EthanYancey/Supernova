use std::collections::VecDeque;
use std::fmt::{Debug, Display, Formatter};
use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::{Ordering, compiler_fence};
use std::sync::mpsc::{self, Receiver, Sender};

use sha2::{Digest, Sha256};
use supernova_evidence::{EvidenceError, EvidenceFrame, EvidenceSnapshot, FrameId, WindowRef};
use thiserror::Error;

pub use supernova_privacy::{
    PrivacyContext, PrivacyDecision, PrivacyPauseReason, PrivacyPolicy, PrivacyPolicyError,
};

mod xcap_backend;

use xcap_backend::XcapWindowBackend;

pub const CAPTURE_WINDOW_MS: u64 = 5_000;
pub const STATIC_INTERVAL_MS: u64 = 500;
pub const ACTIVE_INTERVAL_MS: u64 = 125;
pub const CHANGE_THRESHOLD: f64 = 0.02;
pub const MAX_BUFFER_BYTES: usize = 512 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct CapturePolicy {
    pub window_ms: u64,
    pub static_interval_ms: u64,
    pub active_interval_ms: u64,
    pub change_threshold: f64,
    pub max_buffer_bytes: usize,
}

impl Default for CapturePolicy {
    fn default() -> Self {
        Self {
            window_ms: CAPTURE_WINDOW_MS,
            static_interval_ms: STATIC_INTERVAL_MS,
            active_interval_ms: ACTIVE_INTERVAL_MS,
            change_threshold: CHANGE_THRESHOLD,
            max_buffer_bytes: MAX_BUFFER_BYTES,
        }
    }
}

#[derive(Clone)]
pub struct FramePixels(Arc<Vec<u8>>);

impl FramePixels {
    fn new(pixels: Vec<u8>) -> Self {
        Self(Arc::new(pixels))
    }
}

impl Deref for FramePixels {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        self.0.as_slice()
    }
}

impl AsRef<[u8]> for FramePixels {
    fn as_ref(&self) -> &[u8] {
        self
    }
}

impl PartialEq for FramePixels {
    fn eq(&self, other: &Self) -> bool {
        self.0.as_slice() == other.0.as_slice()
    }
}

impl Eq for FramePixels {}

impl Debug for FramePixels {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "<{} RGBA bytes redacted>", self.len())
    }
}

impl Drop for FramePixels {
    fn drop(&mut self) {
        if let Some(pixels) = Arc::get_mut(&mut self.0) {
            for byte in pixels.iter_mut() {
                // Volatile writes prevent the compiler from removing the clear
                // when the allocation is immediately released.
                unsafe { std::ptr::write_volatile(byte, 0) };
            }
            compiler_fence(Ordering::SeqCst);
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct CapturedFrame {
    captured_at_ms: u64,
    width: u32,
    height: u32,
    pixels: FramePixels,
    content_hash: String,
    window: Option<PrivacyContext>,
}

impl CapturedFrame {
    pub fn from_rgba(
        captured_at_ms: u64,
        width: u32,
        height: u32,
        pixels: Vec<u8>,
        window: Option<PrivacyContext>,
    ) -> Result<Self, CaptureError> {
        let expected = pixel_bytes(width, height)
            .ok_or_else(|| CaptureError::InvalidFrame("frame dimensions overflow".into()))?;
        if width == 0 || height == 0 || pixels.len() != expected {
            return Err(CaptureError::InvalidFrame(format!(
                "expected {expected} RGBA bytes, received {}",
                pixels.len()
            )));
        }
        let content_hash = frame_hash(width, height, &pixels);
        Ok(Self {
            captured_at_ms,
            width,
            height,
            pixels: FramePixels::new(pixels),
            content_hash,
            window,
        })
    }

    pub fn captured_at_ms(&self) -> u64 {
        self.captured_at_ms
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn pixel_bytes(&self) -> usize {
        self.pixels.len()
    }

    pub fn rgba(&self) -> &[u8] {
        self.pixels.as_ref()
    }

    pub fn content_hash(&self) -> &str {
        &self.content_hash
    }

    pub fn window(&self) -> Option<&PrivacyContext> {
        self.window.as_ref()
    }

    fn with_captured_at_ms(&self, captured_at_ms: u64) -> Self {
        Self {
            captured_at_ms,
            ..self.clone()
        }
    }
}

impl Debug for CapturedFrame {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CapturedFrame")
            .field("captured_at_ms", &self.captured_at_ms)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("pixels", &self.pixels)
            .field("content_hash", &self.content_hash)
            .field("has_window_metadata", &self.window.is_some())
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AdaptiveSampler {
    policy: CapturePolicy,
    last_accepted_at_ms: Option<u64>,
    last_accepted_frame: Option<CapturedFrame>,
    next_interval_ms: u64,
}

impl AdaptiveSampler {
    pub fn new(policy: CapturePolicy) -> Self {
        let next_interval_ms = policy.static_interval_ms.min(policy.active_interval_ms);
        Self {
            policy,
            last_accepted_at_ms: None,
            last_accepted_frame: None,
            next_interval_ms,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new(self.policy.clone());
    }

    pub fn consider(&mut self, frame: &CapturedFrame) -> SampleDecision {
        let Some(last_at) = self.last_accepted_at_ms else {
            self.last_accepted_at_ms = Some(frame.captured_at_ms);
            self.last_accepted_frame = Some(frame.clone());
            self.next_interval_ms = self.policy.active_interval_ms;
            return SampleDecision::Accept;
        };
        if frame.captured_at_ms < last_at || frame.captured_at_ms - last_at < self.next_interval_ms
        {
            return SampleDecision::Wait;
        }
        let last = self
            .last_accepted_frame
            .as_ref()
            .expect("last timestamp and frame are set together");
        let difference = frame_difference(last, frame);
        if difference >= self.policy.change_threshold {
            self.last_accepted_at_ms = Some(frame.captured_at_ms);
            self.last_accepted_frame = Some(frame.clone());
            self.next_interval_ms = self.policy.active_interval_ms;
            SampleDecision::Accept
        } else {
            self.next_interval_ms = self.policy.static_interval_ms;
            if last.content_hash == frame.content_hash {
                SampleDecision::Duplicate
            } else {
                SampleDecision::Stable
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleDecision {
    Accept,
    Wait,
    Duplicate,
    Stable,
}

#[derive(Clone)]
pub struct FrozenCapture {
    pub evidence: EvidenceSnapshot,
    pub frames: Vec<CapturedFrame>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureBlockReason {
    Privacy(PrivacyPauseReason),
    NoFocusedWindow,
    CaptureUnavailable,
    MemoryBudgetExceeded,
}

impl CaptureBlockReason {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Privacy(reason) => reason.code(),
            Self::NoFocusedWindow => "no_focused_window",
            Self::CaptureUnavailable => "capture_unavailable",
            Self::MemoryBudgetExceeded => "memory_budget_exceeded",
        }
    }
}

impl Display for CaptureBlockReason {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.code())
    }
}

impl From<PrivacyPauseReason> for CaptureBlockReason {
    fn from(reason: PrivacyPauseReason) -> Self {
        Self::Privacy(reason)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureState {
    Watching,
    Ready,
    Paused,
    Blocked(CaptureBlockReason),
}

impl CaptureState {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Watching => "watching",
            Self::Ready => "ready",
            Self::Paused => "paused",
            Self::Blocked(CaptureBlockReason::Privacy(reason)) => reason.code(),
            Self::Blocked(CaptureBlockReason::NoFocusedWindow) => "no_focused_window",
            Self::Blocked(CaptureBlockReason::CaptureUnavailable) => "capture_unavailable",
            Self::Blocked(CaptureBlockReason::MemoryBudgetExceeded) => "memory_budget_exceeded",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureStatus {
    state: CaptureState,
    buffered_frames: usize,
    buffered_bytes: usize,
    oldest_frame_ms: Option<u64>,
    newest_frame_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureFrameTarget {
    pub width: u32,
    pub height: u32,
    pub window_id: Option<String>,
}

impl CaptureStatus {
    pub fn state(&self) -> CaptureState {
        self.state
    }

    pub fn buffered_frames(&self) -> usize {
        self.buffered_frames
    }

    pub fn buffered_bytes(&self) -> usize {
        self.buffered_bytes
    }

    pub fn oldest_frame_ms(&self) -> Option<u64> {
        self.oldest_frame_ms
    }

    pub fn newest_frame_ms(&self) -> Option<u64> {
        self.newest_frame_ms
    }
}

impl Display for CaptureStatus {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "state={};buffered_frames={};buffered_bytes={};oldest_frame_ms={};newest_frame_ms={}",
            self.state.code(),
            self.buffered_frames,
            self.buffered_bytes,
            optional_number(self.oldest_frame_ms),
            optional_number(self.newest_frame_ms)
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IngestResult {
    Accepted,
    WaitingForInterval,
    Duplicate,
    Stable,
    PrivacySkipped,
    Blocked(CaptureBlockReason),
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapturePoll {
    NoWindow,
    Paused,
    Blocked(CaptureBlockReason),
    Skipped(PrivacyPauseReason),
    Captured(IngestResult),
}

#[derive(Clone)]
struct BufferedFrame {
    frame: CapturedFrame,
    last_observed_at_ms: u64,
}

impl BufferedFrame {
    fn new(frame: CapturedFrame) -> Self {
        let last_observed_at_ms = frame.captured_at_ms;
        Self {
            frame,
            last_observed_at_ms,
        }
    }

    fn as_observed_frame(&self) -> CapturedFrame {
        self.frame.with_captured_at_ms(self.last_observed_at_ms)
    }
}

pub struct CaptureSession {
    policy: CapturePolicy,
    privacy: PrivacyPolicy,
    sampler: AdaptiveSampler,
    buffer: VecDeque<BufferedFrame>,
    buffered_bytes: usize,
    state: CaptureState,
}

impl CaptureSession {
    pub fn new(policy: CapturePolicy, privacy: PrivacyPolicy) -> Result<Self, CaptureError> {
        validate_policy(&policy)?;
        Ok(Self {
            sampler: AdaptiveSampler::new(policy.clone()),
            policy,
            privacy,
            buffer: VecDeque::new(),
            buffered_bytes: 0,
            state: CaptureState::Watching,
        })
    }

    pub fn state(&self) -> CaptureState {
        self.state
    }

    pub fn buffer_len(&self) -> usize {
        self.buffer.len()
    }

    pub fn status(&self) -> CaptureStatus {
        CaptureStatus {
            state: self.state,
            buffered_frames: self.buffer.len(),
            buffered_bytes: self.buffered_bytes,
            oldest_frame_ms: self.buffer.front().map(|frame| frame.frame.captured_at_ms),
            newest_frame_ms: self.buffer.back().map(|frame| frame.last_observed_at_ms),
        }
    }

    pub fn privacy_policy_version(&self) -> String {
        self.privacy.version()
    }

    pub fn current_frame_target(&self) -> Option<CaptureFrameTarget> {
        self.buffer.back().map(|buffered| CaptureFrameTarget {
            width: buffered.frame.width(),
            height: buffered.frame.height(),
            window_id: buffered
                .frame
                .window()
                .map(|window| window.window_id().to_owned()),
        })
    }

    #[cfg(test)]
    fn ingest(&mut self, frame: CapturedFrame) -> IngestResult {
        if self.state == CaptureState::Paused {
            return IngestResult::Paused;
        }
        let decision = match &frame.window {
            Some(context) => self.privacy.evaluate(context),
            None => {
                self.clear_for_block(CaptureBlockReason::Privacy(
                    PrivacyPauseReason::UnknownPrivacy,
                ));
                return IngestResult::Blocked(CaptureBlockReason::Privacy(
                    PrivacyPauseReason::UnknownPrivacy,
                ));
            }
        };
        match self.apply_privacy_decision(decision) {
            PrivacyDecision::Allow => self.ingest_allowed(frame),
            PrivacyDecision::Skip(_) => IngestResult::PrivacySkipped,
            PrivacyDecision::Pause(reason) => {
                IngestResult::Blocked(CaptureBlockReason::Privacy(reason))
            }
        }
    }

    pub fn tick(&mut self, now_ms: u64) -> bool {
        if self.state == CaptureState::Paused {
            return false;
        }
        let before = self.status();
        let cutoff = now_ms.saturating_sub(self.policy.window_ms);
        while self
            .buffer
            .front()
            .is_some_and(|frame| frame.last_observed_at_ms < cutoff)
        {
            self.pop_front();
        }
        if self.buffer.is_empty() {
            self.sampler.reset();
            if self.state == CaptureState::Ready {
                self.state = CaptureState::Watching;
            }
        }
        self.status() != before
    }

    pub fn clear(&mut self) {
        self.buffer.clear();
        self.buffered_bytes = 0;
        self.sampler.reset();
        if self.state == CaptureState::Ready {
            self.state = CaptureState::Watching;
        }
    }

    pub fn pause(&mut self) {
        self.buffer.clear();
        self.buffered_bytes = 0;
        self.sampler.reset();
        self.state = CaptureState::Paused;
    }

    pub fn resume(&mut self) {
        if matches!(self.state, CaptureState::Paused | CaptureState::Blocked(_)) {
            self.sampler = AdaptiveSampler::new(self.policy.clone());
            self.state = CaptureState::Watching;
        }
    }

    pub fn freeze(&mut self, frozen_at_ms: u64) -> Result<FrozenCapture, CaptureError> {
        self.tick(frozen_at_ms);
        let frames: Vec<_> = self
            .buffer
            .iter()
            .map(BufferedFrame::as_observed_frame)
            .collect();
        let primary = frames.last().ok_or(CaptureError::EmptyBuffer)?;
        let frame_id = |frame: &CapturedFrame| {
            FrameId::new(format!("{}-{}", frame.captured_at_ms, frame.content_hash))
        };
        let mut evidence_frames = Vec::with_capacity(frames.len());
        for frame in &frames {
            let id = frame_id(frame)?;
            let window = frame.window.as_ref().map(|window| WindowRef {
                application_id: window.application_id().to_owned(),
                window_id: window.window_id().to_owned(),
                title: window.title().map(str::to_owned),
            });
            evidence_frames.push(EvidenceFrame {
                frame_id: id.clone(),
                captured_at_ms: frame.captured_at_ms as i64,
                width: frame.width,
                height: frame.height,
                scale: 1.0,
                display_id: frame
                    .window
                    .as_ref()
                    .map(|window| window.window_id().to_owned())
                    .unwrap_or_else(|| "screen".into()),
                source_window: window,
                frame_hash: frame.content_hash.clone(),
                asset_ref: format!("frames/{id}.rgba"),
            });
        }
        let evidence = EvidenceSnapshot::freeze(
            frame_id(primary)?,
            evidence_frames,
            frozen_at_ms as i64,
            self.privacy.version(),
        )?;
        Ok(FrozenCapture { evidence, frames })
    }

    fn prepare_context(&mut self, context: &PrivacyContext) -> PrivacyDecision {
        let decision = self.privacy.evaluate(context);
        self.apply_privacy_decision(decision)
    }

    fn apply_privacy_decision(&mut self, decision: PrivacyDecision) -> PrivacyDecision {
        match decision {
            PrivacyDecision::Allow => {
                if matches!(self.state, CaptureState::Blocked(_)) {
                    self.sampler = AdaptiveSampler::new(self.policy.clone());
                    self.state = CaptureState::Watching;
                }
                PrivacyDecision::Allow
            }
            PrivacyDecision::Skip(reason) => {
                self.clear_for_block(reason.into());
                PrivacyDecision::Skip(reason)
            }
            PrivacyDecision::Pause(reason) => {
                self.clear_for_block(reason.into());
                PrivacyDecision::Pause(reason)
            }
        }
    }

    fn clear_for_block(&mut self, reason: CaptureBlockReason) {
        self.buffer.clear();
        self.buffered_bytes = 0;
        self.sampler.reset();
        self.state = CaptureState::Blocked(reason);
    }

    fn observe_no_window(&mut self) {
        if self.state != CaptureState::Paused {
            self.clear_for_block(CaptureBlockReason::NoFocusedWindow);
        }
    }

    fn capture_unavailable(&mut self) {
        if self.state != CaptureState::Paused {
            self.clear_for_block(CaptureBlockReason::CaptureUnavailable);
        }
    }

    fn ingest_allowed(&mut self, frame: CapturedFrame) -> IngestResult {
        match self.sampler.consider(&frame) {
            SampleDecision::Wait => IngestResult::WaitingForInterval,
            SampleDecision::Duplicate => {
                self.mark_last_observed(frame.captured_at_ms);
                IngestResult::Duplicate
            }
            SampleDecision::Stable => IngestResult::Stable,
            SampleDecision::Accept => {
                self.trim_buffer_to_latest(frame.captured_at_ms);
                if self.buffered_bytes + frame.pixel_bytes() > self.policy.max_buffer_bytes {
                    self.clear_for_block(CaptureBlockReason::MemoryBudgetExceeded);
                    return IngestResult::Blocked(CaptureBlockReason::MemoryBudgetExceeded);
                }
                self.buffered_bytes += frame.pixel_bytes();
                self.buffer.push_back(BufferedFrame::new(frame));
                self.state = CaptureState::Ready;
                IngestResult::Accepted
            }
        }
    }

    fn mark_last_observed(&mut self, observed_at_ms: u64) {
        if let Some(last) = self.buffer.back_mut() {
            last.last_observed_at_ms = observed_at_ms;
        }
    }

    fn trim_buffer_to_latest(&mut self, latest_ms: u64) {
        let cutoff = latest_ms.saturating_sub(self.policy.window_ms);
        while self
            .buffer
            .front()
            .is_some_and(|frame| frame.last_observed_at_ms < cutoff)
        {
            self.pop_front();
        }
    }

    fn pop_front(&mut self) {
        if let Some(frame) = self.buffer.pop_front() {
            self.buffered_bytes = self
                .buffered_bytes
                .saturating_sub(frame.frame.pixel_bytes());
        }
    }
}

trait CaptureBackend {
    type Observation;

    fn observe(&mut self) -> Result<Option<Self::Observation>, CaptureBackendError>;

    fn privacy_context<'a>(&self, observation: &'a Self::Observation) -> &'a PrivacyContext;

    fn capture(
        &mut self,
        observation: Self::Observation,
        now_ms: u64,
    ) -> Result<CapturedFrame, CaptureBackendError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CaptureBackendError(String);

impl CaptureBackendError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl Display for CaptureBackendError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for CaptureBackendError {}

impl From<CaptureBackendError> for CaptureError {
    fn from(error: CaptureBackendError) -> Self {
        Self::Backend(error.to_string())
    }
}

struct CaptureControllerCore<B: CaptureBackend> {
    backend: B,
    session: CaptureSession,
    subscribers: Vec<Sender<CaptureStatus>>,
    last_published: CaptureStatus,
}

impl<B: CaptureBackend> CaptureControllerCore<B> {
    fn new(
        policy: CapturePolicy,
        privacy: PrivacyPolicy,
        backend: B,
    ) -> Result<Self, CaptureError> {
        let session = CaptureSession::new(policy, privacy)?;
        let last_published = session.status();
        Ok(Self {
            backend,
            session,
            subscribers: Vec::new(),
            last_published,
        })
    }

    fn status(&self) -> CaptureStatus {
        self.session.status()
    }

    fn current_frame_target(&self) -> Option<CaptureFrameTarget> {
        self.session.current_frame_target()
    }

    fn subscribe(&mut self) -> Receiver<CaptureStatus> {
        let (sender, receiver) = mpsc::channel();
        let _ = sender.send(self.session.status());
        self.subscribers.push(sender);
        receiver
    }

    fn poll(&mut self, now_ms: u64) -> Result<CapturePoll, CaptureError> {
        if self.session.state() == CaptureState::Paused {
            self.session.tick(now_ms);
            self.publish();
            return Ok(CapturePoll::Paused);
        }

        let observation = match self.backend.observe() {
            Ok(Some(observation)) => observation,
            Ok(None) => {
                self.session.observe_no_window();
                self.publish();
                return Ok(CapturePoll::NoWindow);
            }
            Err(error) => {
                self.session.capture_unavailable();
                self.publish();
                return Err(error.into());
            }
        };

        let decision = {
            let context = self.backend.privacy_context(&observation);
            self.session.prepare_context(context)
        };
        match decision {
            PrivacyDecision::Allow => {
                let frame = match self.backend.capture(observation, now_ms) {
                    Ok(frame) => frame,
                    Err(error) => {
                        self.session.capture_unavailable();
                        self.publish();
                        return Err(error.into());
                    }
                };
                let result = self.session.ingest_allowed(frame);
                self.session.tick(now_ms);
                self.publish();
                Ok(CapturePoll::Captured(result))
            }
            PrivacyDecision::Skip(reason) => {
                self.publish();
                Ok(CapturePoll::Skipped(reason))
            }
            PrivacyDecision::Pause(reason) => {
                self.publish();
                Ok(CapturePoll::Blocked(reason.into()))
            }
        }
    }

    fn pause(&mut self) {
        self.session.pause();
        self.publish();
    }

    fn resume(&mut self) {
        self.session.resume();
        self.publish();
    }

    fn clear(&mut self) {
        self.session.clear();
        self.publish();
    }

    fn tick(&mut self, now_ms: u64) {
        self.session.tick(now_ms);
        self.publish();
    }

    fn freeze(&mut self, frozen_at_ms: u64) -> Result<FrozenCapture, CaptureError> {
        let frozen = self.session.freeze(frozen_at_ms);
        self.publish();
        frozen
    }

    fn publish(&mut self) {
        let status = self.session.status();
        if status == self.last_published {
            return;
        }
        self.last_published = status.clone();
        self.subscribers
            .retain(|subscriber| subscriber.send(status.clone()).is_ok());
    }
}

pub struct CaptureController {
    core: CaptureControllerCore<XcapWindowBackend>,
}

impl CaptureController {
    pub fn new(policy: CapturePolicy, privacy: PrivacyPolicy) -> Result<Self, CaptureError> {
        Ok(Self {
            core: CaptureControllerCore::new(policy, privacy, XcapWindowBackend::new())?,
        })
    }

    pub fn status(&self) -> CaptureStatus {
        self.core.status()
    }

    pub fn current_frame_target(&self) -> Option<CaptureFrameTarget> {
        self.core.current_frame_target()
    }

    pub fn subscribe(&mut self) -> Receiver<CaptureStatus> {
        self.core.subscribe()
    }

    pub fn poll(&mut self, now_ms: u64) -> Result<CapturePoll, CaptureError> {
        self.core.poll(now_ms)
    }

    pub fn pause(&mut self) {
        self.core.pause();
    }

    pub fn resume(&mut self) {
        self.core.resume();
    }

    pub fn clear(&mut self) {
        self.core.clear();
    }

    pub fn tick(&mut self, now_ms: u64) {
        self.core.tick(now_ms);
    }

    pub fn freeze(&mut self, frozen_at_ms: u64) -> Result<FrozenCapture, CaptureError> {
        self.core.freeze(frozen_at_ms)
    }
}

fn validate_policy(policy: &CapturePolicy) -> Result<(), CaptureError> {
    if policy.window_ms == 0
        || policy.static_interval_ms == 0
        || policy.active_interval_ms == 0
        || policy.active_interval_ms > policy.static_interval_ms
        || policy.max_buffer_bytes == 0
        || !policy.change_threshold.is_finite()
        || !(0.0..=1.0).contains(&policy.change_threshold)
    {
        return Err(CaptureError::InvalidPolicy);
    }
    Ok(())
}

fn pixel_bytes(width: u32, height: u32) -> Option<usize> {
    (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)
}

fn frame_hash(width: u32, height: u32, pixels: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(width.to_le_bytes());
    hash.update(height.to_le_bytes());
    hash.update(pixels);
    hex::encode(hash.finalize())
}

fn frame_difference(left: &CapturedFrame, right: &CapturedFrame) -> f64 {
    if left.width != right.width || left.height != right.height {
        return 1.0;
    }
    let pixel_count = left.width as usize * left.height as usize;
    let samples = pixel_count.clamp(1, 1024);
    let mut difference = 0u64;
    for sample in 0..samples {
        let pixel = if samples == 1 {
            0
        } else {
            sample * (pixel_count - 1) / (samples - 1)
        };
        let offset = pixel * 4;
        for channel in 0..4 {
            difference +=
                left.pixels[offset + channel].abs_diff(right.pixels[offset + channel]) as u64;
        }
    }
    difference as f64 / (samples as f64 * 4.0 * 255.0)
}

fn optional_number(value: Option<u64>) -> String {
    value.map_or_else(|| "none".into(), |value| value.to_string())
}

#[derive(Debug, Error)]
pub enum CaptureError {
    #[error("capture policy is invalid")]
    InvalidPolicy,
    #[error("captured frame is invalid: {0}")]
    InvalidFrame(String),
    #[error("capture buffer is empty")]
    EmptyBuffer,
    #[error("capture backend failed: {0}")]
    Backend(String),
    #[error(transparent)]
    Evidence(#[from] EvidenceError),
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn context(application: &str, title: &str) -> PrivacyContext {
        PrivacyContext::observed(application, "window-1").with_title(title)
    }

    fn frame(at_ms: u64, color: u8, context: PrivacyContext) -> CapturedFrame {
        let level = match color {
            1 => 0,
            2 => 255,
            3 => 64,
            other => other,
        };
        CapturedFrame::from_rgba(
            at_ms,
            2,
            2,
            [level, level, level, 255].repeat(4),
            Some(context),
        )
        .unwrap()
    }

    #[test]
    fn adaptive_sampler_uses_burst_and_static_intervals() {
        let mut sampler = AdaptiveSampler::new(CapturePolicy::default());
        let ctx = context("Example", "Editor");
        assert_eq!(
            sampler.consider(&frame(0, 1, ctx.clone())),
            SampleDecision::Accept
        );
        assert_eq!(
            sampler.consider(&frame(100, 2, ctx.clone())),
            SampleDecision::Wait
        );
        assert_eq!(
            sampler.consider(&frame(200, 2, ctx.clone())),
            SampleDecision::Accept
        );
        assert_eq!(
            sampler.consider(&frame(400, 2, ctx.clone())),
            SampleDecision::Duplicate
        );
        assert_eq!(
            sampler.consider(&frame(600, 3, ctx.clone())),
            SampleDecision::Wait
        );
        assert_eq!(
            sampler.consider(&frame(900, 3, ctx)),
            SampleDecision::Accept
        );
    }

    #[test]
    fn threshold_distinguishes_visible_change_from_small_noise() {
        let mut pixels = vec![0u8; 64 * 16 * 4];
        pixels[0] = 10;
        let base = CapturedFrame::from_rgba(
            0,
            64,
            16,
            pixels.clone(),
            Some(context("Example", "Editor")),
        )
        .unwrap();
        let mut noisy = pixels.clone();
        noisy[0] = 11;
        let noise =
            CapturedFrame::from_rgba(200, 64, 16, noisy, Some(context("Example", "Editor")))
                .unwrap();
        let mut changed = pixels;
        for pixel in 0..64 * 16 {
            changed[pixel * 4] = 255;
        }
        let visible =
            CapturedFrame::from_rgba(800, 64, 16, changed, Some(context("Example", "Editor")))
                .unwrap();

        let mut sampler = AdaptiveSampler::new(CapturePolicy::default());
        assert_eq!(sampler.consider(&base), SampleDecision::Accept);
        assert_eq!(sampler.consider(&noise), SampleDecision::Stable);
        assert_eq!(sampler.consider(&visible), SampleDecision::Accept);
    }

    #[test]
    fn controlled_screen_track_covers_motion_and_static_tail() {
        let mut session =
            CaptureSession::new(CapturePolicy::default(), PrivacyPolicy::default()).unwrap();
        let ctx = context("Example", "Editor");

        for timestamp in (0..2_000).step_by(125) {
            session.ingest(frame(timestamp, 1, ctx.clone()));
        }
        for (index, timestamp) in (2_125..3_001).step_by(125).enumerate() {
            let color = if index % 2 == 0 { 2 } else { 1 };
            assert_eq!(
                session.ingest(frame(timestamp, color, ctx.clone())),
                IngestResult::Accepted
            );
        }
        for timestamp in (3_125..=8_000).step_by(125) {
            session.ingest(frame(timestamp, 3, ctx.clone()));
        }

        let frozen = session.freeze(8_000).unwrap();
        assert!(frozen.frames.len() <= 40);
        assert_eq!(frozen.evidence.frames().len(), frozen.frames.len());
        assert_eq!(frozen.frames.first().unwrap().captured_at_ms(), 3_000);
        assert_eq!(frozen.frames.last().unwrap().captured_at_ms(), 8_000);
    }

    #[test]
    fn ring_buffer_keeps_five_seconds_and_dedupes() {
        let mut session =
            CaptureSession::new(CapturePolicy::default(), PrivacyPolicy::default()).unwrap();
        let ctx = context("Example", "Editor");
        assert_eq!(
            session.ingest(frame(0, 1, ctx.clone())),
            IngestResult::Accepted
        );
        assert_eq!(
            session.ingest(frame(1000, 2, ctx.clone())),
            IngestResult::Accepted
        );
        assert_eq!(
            session.ingest(frame(3000, 3, ctx.clone())),
            IngestResult::Accepted
        );
        assert_eq!(
            session.ingest(frame(6000, 4, ctx.clone())),
            IngestResult::Accepted
        );
        assert_eq!(session.buffer_len(), 3);
        assert_eq!(
            session.ingest(frame(6100, 4, ctx)),
            IngestResult::WaitingForInterval
        );
        assert!(session.tick(6001));
        assert_eq!(session.buffer_len(), 2);
        assert_eq!(session.status().oldest_frame_ms(), Some(3000));
        assert!(session.tick(11_001));
        assert_eq!(session.buffer_len(), 0);
        assert_eq!(session.state(), CaptureState::Watching);
    }

    #[test]
    fn static_screen_refreshes_observation_time_without_storing_new_pixels() {
        let mut session =
            CaptureSession::new(CapturePolicy::default(), PrivacyPolicy::default()).unwrap();
        let ctx = context("Example", "Editor");
        for observed_at in (0..=10_000).step_by(500) {
            session.ingest(frame(observed_at, 1, ctx.clone()));
        }
        session.tick(10_000);
        assert_eq!(session.buffer_len(), 1);
        assert_eq!(session.state(), CaptureState::Ready);
        assert_eq!(session.status().newest_frame_ms(), Some(10_000));

        let frozen = session.freeze(10_000).unwrap();
        assert_eq!(frozen.frames[0].captured_at_ms(), 10_000);
    }

    #[test]
    fn freeze_expires_old_frames_and_memory_budget_fails_closed() {
        let mut session =
            CaptureSession::new(CapturePolicy::default(), PrivacyPolicy::default()).unwrap();
        session.ingest(frame(0, 1, context("Example", "Editor")));
        assert!(matches!(
            session.freeze(6_000),
            Err(CaptureError::EmptyBuffer)
        ));

        let policy = CapturePolicy {
            max_buffer_bytes: 20,
            ..CapturePolicy::default()
        };
        let mut bounded = CaptureSession::new(policy, PrivacyPolicy::default()).unwrap();
        assert_eq!(
            bounded.ingest(frame(0, 1, context("Example", "Editor"))),
            IngestResult::Accepted
        );
        assert_eq!(bounded.status().buffered_bytes(), 16);
        assert_eq!(
            bounded.ingest(frame(1_000, 2, context("Example", "Editor"))),
            IngestResult::Blocked(CaptureBlockReason::MemoryBudgetExceeded)
        );
        assert_eq!(bounded.buffer_len(), 0);
        assert_eq!(bounded.status().buffered_bytes(), 0);
    }

    #[test]
    fn expiry_resets_sampler_and_stable_frames_preserve_capture_time() {
        let mut session =
            CaptureSession::new(CapturePolicy::default(), PrivacyPolicy::default()).unwrap();
        let ctx = context("Example", "Editor");
        assert_eq!(
            session.ingest(frame(0, 1, ctx.clone())),
            IngestResult::Accepted
        );
        session.tick(6_000);
        assert_eq!(session.buffer_len(), 0);
        assert_eq!(session.ingest(frame(6_100, 1, ctx)), IngestResult::Accepted);

        let mut pixels = vec![0u8; 64 * 16 * 4];
        pixels[0] = 10;
        let base = CapturedFrame::from_rgba(
            0,
            64,
            16,
            pixels.clone(),
            Some(context("Example", "Editor")),
        )
        .unwrap();
        let mut nearly_same = pixels;
        nearly_same[0] = 11;
        let stable =
            CapturedFrame::from_rgba(500, 64, 16, nearly_same, Some(context("Example", "Editor")))
                .unwrap();
        let mut provenance =
            CaptureSession::new(CapturePolicy::default(), PrivacyPolicy::default()).unwrap();
        assert_eq!(provenance.ingest(base), IngestResult::Accepted);
        assert_eq!(provenance.ingest(stable), IngestResult::Stable);
        let frozen = provenance.freeze(1_000).unwrap();
        assert_eq!(frozen.frames[0].captured_at_ms(), 0);
    }

    #[test]
    fn privacy_gate_pauses_sensitive_input_clears_and_recovers() {
        let mut policy = PrivacyPolicy::default();
        policy.exclude_application("secret-chat").unwrap();
        let mut session = CaptureSession::new(CapturePolicy::default(), policy).unwrap();
        assert_eq!(
            session.ingest(frame(0, 1, context("Example", "Editor"))),
            IngestResult::Accepted
        );

        let secure = context("Example", "Editor").with_secure_input_active(true);
        assert_eq!(
            session.ingest(frame(1000, 2, secure)),
            IngestResult::Blocked(CaptureBlockReason::Privacy(PrivacyPauseReason::SecureInput))
        );
        assert_eq!(session.buffer_len(), 0);
        assert_eq!(
            session.state(),
            CaptureState::Blocked(CaptureBlockReason::Privacy(PrivacyPauseReason::SecureInput))
        );
        assert_eq!(
            session.ingest(frame(2000, 3, context("Example", "Editor"))),
            IngestResult::Accepted
        );
        assert_eq!(
            session.ingest(frame(3000, 4, context("Secret-Chat", "Messages"))),
            IngestResult::PrivacySkipped
        );
        assert_eq!(session.buffer_len(), 0);
    }

    #[test]
    fn unknown_privacy_sensitive_windows_and_no_window_fail_closed() {
        let mut session =
            CaptureSession::new(CapturePolicy::default(), PrivacyPolicy::default()).unwrap();
        let unknown = PrivacyContext::unknown("Example", "window-1").with_title("Editor");
        assert_eq!(
            session.ingest(frame(0, 1, unknown)),
            IngestResult::Blocked(CaptureBlockReason::Privacy(
                PrivacyPauseReason::UnknownPrivacy
            ))
        );
        assert_eq!(session.buffer_len(), 0);

        assert_eq!(
            session.ingest(frame(1000, 2, context("Google Chrome", "Incognito"))),
            IngestResult::Blocked(CaptureBlockReason::Privacy(
                PrivacyPauseReason::PrivateWindow
            ))
        );
        assert_eq!(
            session.ingest(frame(2000, 3, context("SecurityAgent", "Authentication"))),
            IngestResult::Blocked(CaptureBlockReason::Privacy(
                PrivacyPauseReason::SystemAuthorization
            ))
        );
        assert_eq!(session.buffer_len(), 0);
    }

    #[test]
    fn clear_pause_and_resume_are_observable() {
        let mut session =
            CaptureSession::new(CapturePolicy::default(), PrivacyPolicy::default()).unwrap();
        assert_eq!(
            session.ingest(frame(0, 1, context("Example", "Editor"))),
            IngestResult::Accepted
        );
        session.clear();
        assert_eq!(session.buffer_len(), 0);
        assert_eq!(session.state(), CaptureState::Watching);

        assert_eq!(
            session.ingest(frame(1000, 1, context("Example", "Editor"))),
            IngestResult::Accepted
        );
        session.pause();
        assert_eq!(session.buffer_len(), 0);
        assert_eq!(session.state(), CaptureState::Paused);
        assert_eq!(
            session.ingest(frame(2000, 3, context("Example", "Editor"))),
            IngestResult::Paused
        );
        session.resume();
        assert_eq!(session.state(), CaptureState::Watching);
        assert_eq!(
            session.ingest(frame(3000, 1, context("Example", "Editor"))),
            IngestResult::Accepted
        );
    }

    #[test]
    fn freeze_is_immutable_and_records_privacy_policy_version() {
        let mut privacy = PrivacyPolicy::default();
        privacy.exclude_application("Secret").unwrap();
        let expected_version = privacy.version();
        let mut session = CaptureSession::new(CapturePolicy::default(), privacy).unwrap();
        let ctx = context("Example", "Editor");
        session.ingest(frame(0, 1, ctx.clone()));
        session.ingest(frame(1000, 2, ctx.clone()));
        let frozen = session.freeze(2000).unwrap();
        assert_eq!(frozen.frames.len(), 2);
        assert_eq!(frozen.evidence.frames().len(), 2);
        assert_eq!(frozen.evidence.privacy_policy_version(), expected_version);
        assert_ne!(session.state(), CaptureState::Paused);
        assert_eq!(session.ingest(frame(2100, 3, ctx)), IngestResult::Accepted);
        assert_eq!(frozen.evidence.frames().len(), 2);
    }

    #[test]
    fn debug_output_redacts_frame_pixels_and_window_title() {
        let private_frame = frame(0, 1, context("Example", "Secret Project"));
        let output = format!("{private_frame:?}");
        assert!(output.contains("RGBA bytes redacted"));
        assert!(!output.contains("Secret Project"));
        assert!(!output.contains("[0, 0, 0"));
    }

    #[test]
    fn invalid_frames_and_policies_are_rejected() {
        assert!(CapturedFrame::from_rgba(0, 0, 1, vec![], None).is_err());
        assert!(CapturedFrame::from_rgba(0, 1, 1, vec![0; 3], None).is_err());
        let invalid = CapturePolicy {
            static_interval_ms: 125,
            active_interval_ms: 500,
            ..CapturePolicy::default()
        };
        assert!(matches!(
            CaptureSession::new(invalid, PrivacyPolicy::default()),
            Err(CaptureError::InvalidPolicy)
        ));
    }

    struct Observed {
        context: PrivacyContext,
    }

    struct FakeBackend {
        observations: VecDeque<Option<Observed>>,
        capture_calls: Arc<AtomicUsize>,
    }

    struct FailingBackend;

    impl CaptureBackend for FailingBackend {
        type Observation = Observed;

        fn observe(&mut self) -> Result<Option<Self::Observation>, CaptureBackendError> {
            Err(CaptureBackendError::new("backend unavailable"))
        }

        fn privacy_context<'a>(&self, _observation: &'a Self::Observation) -> &'a PrivacyContext {
            unreachable!("no observation is returned by the failing backend")
        }

        fn capture(
            &mut self,
            _observation: Self::Observation,
            _now_ms: u64,
        ) -> Result<CapturedFrame, CaptureBackendError> {
            unreachable!("no capture is requested from the failing backend")
        }
    }

    impl CaptureBackend for FakeBackend {
        type Observation = Observed;

        fn observe(&mut self) -> Result<Option<Self::Observation>, CaptureBackendError> {
            Ok(self.observations.pop_front().flatten())
        }

        fn privacy_context<'a>(&self, observation: &'a Self::Observation) -> &'a PrivacyContext {
            &observation.context
        }

        fn capture(
            &mut self,
            observation: Self::Observation,
            now_ms: u64,
        ) -> Result<CapturedFrame, CaptureBackendError> {
            let call = self.capture_calls.fetch_add(1, Ordering::SeqCst) as u8;
            CapturedFrame::from_rgba(
                now_ms,
                1,
                1,
                vec![call, call, call, 255],
                Some(observation.context),
            )
            .map_err(|error| CaptureBackendError::new(error.to_string()))
        }
    }

    #[test]
    fn controller_blocks_before_requesting_pixels() {
        let capture_calls = Arc::new(AtomicUsize::new(0));
        let backend = FakeBackend {
            observations: VecDeque::from([Some(Observed {
                context: context("1Password", "Vault"),
            })]),
            capture_calls: capture_calls.clone(),
        };
        let mut controller =
            CaptureControllerCore::new(CapturePolicy::default(), PrivacyPolicy::default(), backend)
                .unwrap();
        assert_eq!(
            controller.poll(0).unwrap(),
            CapturePoll::Blocked(CaptureBlockReason::Privacy(
                PrivacyPauseReason::SensitiveApplication
            ))
        );
        assert_eq!(capture_calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn controller_status_stream_exposes_ready_clear_and_pause() {
        let backend = FakeBackend {
            observations: VecDeque::from([
                Some(Observed {
                    context: context("Example", "Editor"),
                }),
                Some(Observed {
                    context: context("Example", "Editor"),
                }),
            ]),
            capture_calls: Arc::new(AtomicUsize::new(0)),
        };
        let mut controller =
            CaptureControllerCore::new(CapturePolicy::default(), PrivacyPolicy::default(), backend)
                .unwrap();
        let statuses = controller.subscribe();
        assert_eq!(statuses.recv().unwrap().state(), CaptureState::Watching);

        assert_eq!(
            controller.poll(0).unwrap(),
            CapturePoll::Captured(IngestResult::Accepted)
        );
        let ready = statuses.recv().unwrap();
        assert_eq!(ready.state(), CaptureState::Ready);
        assert_eq!(ready.buffered_frames(), 1);

        controller.clear();
        let cleared = statuses.recv().unwrap();
        assert_eq!(cleared.state(), CaptureState::Watching);
        assert_eq!(cleared.buffered_frames(), 0);

        assert_eq!(
            controller.poll(1000).unwrap(),
            CapturePoll::Captured(IngestResult::Accepted)
        );
        assert_eq!(statuses.recv().unwrap().state(), CaptureState::Ready);
        controller.pause();
        let paused = statuses.recv().unwrap();
        assert_eq!(paused.state(), CaptureState::Paused);
        assert_eq!(paused.buffered_frames(), 0);
        assert_eq!(controller.poll(1100).unwrap(), CapturePoll::Paused);
    }

    #[test]
    fn backend_error_publishes_capture_unavailable_instead_of_stale_ready() {
        let mut controller = CaptureControllerCore::new(
            CapturePolicy::default(),
            PrivacyPolicy::default(),
            FailingBackend,
        )
        .unwrap();
        let statuses = controller.subscribe();
        assert!(controller.poll(0).is_err());
        assert_eq!(
            controller.status().state(),
            CaptureState::Blocked(CaptureBlockReason::CaptureUnavailable)
        );
        let published: Vec<_> = statuses.try_iter().collect();
        assert_eq!(
            published.last().unwrap().state(),
            CaptureState::Blocked(CaptureBlockReason::CaptureUnavailable)
        );
    }
}
