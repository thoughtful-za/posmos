use std::sync::Mutex;

use crate::error::PosmosError;
use crate::pan::MAX_OCR_BYTES;
use crate::parse::extract_partial;
use crate::profile::ReceiptProfileId;
use crate::receipt::{ParsedReceipt, PartialReceipt};
use crate::validate::validate_partial;

const LOCK_STABLE_FRAMES: u8 = 3;
const RECEIPT_GONE_FRAMES: u8 = 4;
const TORCH_ON_BELOW: f32 = 0.32;
const TORCH_OFF_ABOVE: f32 = 0.44;
const CURL_FLATTEN_ABOVE: f32 = 0.45;
const MIN_RECEIPT_AREA: f32 = 0.22;
const CENTER_TOLERANCE: f32 = 0.12;

/// Directional HUD guidance for aligning a thermal slip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum GuidanceArrow {
    Up,
    Down,
    Left,
    Right,
    Flatten,
    Closer,
    HoldSteady,
    Locked,
}

/// Per-field lock flags for the seven required receipt fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, uniffi::Record)]
pub struct FieldLocks {
    pub date_time: bool,
    pub terminal_id: bool,
    pub uti: bool,
    pub rrn: bool,
    pub auth_code: bool,
    pub response_code: bool,
    pub total_amount_cents: bool,
}

impl FieldLocks {
    pub fn locked_count(self) -> u8 {
        [
            self.date_time,
            self.terminal_id,
            self.uti,
            self.rrn,
            self.auth_code,
            self.response_code,
            self.total_amount_cents,
        ]
        .into_iter()
        .filter(|v| *v)
        .count() as u8
    }
}

/// Geometry and photometrics for a single camera frame.
#[derive(Debug, Clone, uniffi::Record)]
pub struct ScanFrameInput {
    pub ocr_text: String,
    /// Mean luminance in `0.0..=1.0`.
    pub mean_luminance: f32,
    /// Normalised receipt bounding box (`0.0..=1.0`). Zero area means "not found".
    pub receipt_left: f32,
    pub receipt_top: f32,
    pub receipt_right: f32,
    pub receipt_bottom: f32,
    /// Curl / warp estimate in `0.0..=1.0`.
    pub curl_score: f32,
    /// Focus / sharpness estimate in `0.0..=1.0`.
    pub sharpness: f32,
}

/// Live HUD snapshot consumed by the iOS and Android SDKs.
#[derive(Debug, Clone, uniffi::Record)]
pub struct ScanFrameState {
    pub lock_percent: u8,
    pub field_locks: FieldLocks,
    pub guidance: GuidanceArrow,
    pub torch_recommended: bool,
    /// `"Point at till receipt"` until the first field locks; otherwise empty.
    pub prompt: String,
    pub receipt_locked: bool,
    pub parsed_receipt: Option<ParsedReceipt>,
}

/// Stateful live HUD engine. One instance per scan session.
#[derive(uniffi::Object)]
pub struct HudEngine {
    inner: Mutex<HudEngineInner>,
}

struct HudEngineInner {
    profile_id: ReceiptProfileId,
    stable: [u8; 7],
    last: PartialReceipt,
    confirmed: PartialReceipt,
    locks: FieldLocks,
    torch_on: bool,
    empty_frames: u8,
    pending_amount: Option<i64>,
    pending_amount_hits: u8,
}

#[uniffi::export]
impl HudEngine {
    #[uniffi::constructor]
    pub fn new() -> std::sync::Arc<Self> {
        Self::with_profile(ReceiptProfileId::EmvThermalV1)
    }

    #[uniffi::constructor]
    pub fn with_profile(profile_id: ReceiptProfileId) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            inner: Mutex::new(HudEngineInner {
                profile_id,
                stable: [0; 7],
                last: PartialReceipt::default(),
                confirmed: PartialReceipt::default(),
                locks: FieldLocks::default(),
                torch_on: false,
                empty_frames: 0,
                pending_amount: None,
                pending_amount_hits: 0,
            }),
        })
    }

    pub fn reset(&self) -> Result<(), PosmosError> {
        let mut inner = self.inner.lock().map_err(|_| PosmosError::Internal)?;
        inner.stable = [0; 7];
        inner.last = PartialReceipt::default();
        inner.confirmed = PartialReceipt::default();
        inner.locks = FieldLocks::default();
        inner.torch_on = false;
        inner.empty_frames = 0;
        inner.pending_amount = None;
        inner.pending_amount_hits = 0;
        Ok(())
    }

    pub fn process_frame(&self, input: ScanFrameInput) -> Result<ScanFrameState, PosmosError> {
        if input.ocr_text.len() > MAX_OCR_BYTES {
            return Err(PosmosError::InputTooLarge);
        }
        let mut inner = self.inner.lock().map_err(|_| PosmosError::Internal)?;
        inner.process(input)
    }
}

impl HudEngineInner {
    fn process(&mut self, input: ScanFrameInput) -> Result<ScanFrameState, PosmosError> {
        let luminance = input.mean_luminance.clamp(0.0, 1.0);
        if self.torch_on {
            if luminance >= TORCH_OFF_ABOVE {
                self.torch_on = false;
            }
        } else if luminance <= TORCH_ON_BELOW {
            self.torch_on = true;
        }

        let partial = if input.ocr_text.trim().is_empty() {
            PartialReceipt::default()
        } else {
            extract_partial(&input.ocr_text, self.profile_id).unwrap_or_default()
        };

        if input.ocr_text.trim().is_empty() {
            self.empty_frames = self.empty_frames.saturating_add(1);
            if self.empty_frames >= RECEIPT_GONE_FRAMES {
                self.clear_receipt();
            }
        } else {
            self.empty_frames = 0;
            if same_new_receipt(&self.confirmed, &self.last, &partial) {
                self.clear_receipt();
            }
            // Do not mix fields from a frame whose identity disagrees with the lock.
            if identity_conflicts(&self.confirmed, &partial) {
                self.last = partial;
            } else {
                self.update_locks(&partial);
                self.last = partial;
            }
        }

        let locked_count = self.locks.locked_count();
        let lock_percent = ((locked_count as u16) * 100 / 7) as u8;
        let prompt = if locked_count == 0 {
            "Point at till receipt".to_string()
        } else {
            String::new()
        };

        let parsed = if locked_count == 7 {
            validate_partial(&self.confirmed).ok()
        } else {
            None
        };
        let receipt_locked = parsed.is_some();
        let guidance = self.guidance(&input, receipt_locked, locked_count);

        Ok(ScanFrameState {
            lock_percent: if receipt_locked { 100 } else { lock_percent },
            field_locks: self.locks,
            guidance,
            torch_recommended: self.torch_on,
            prompt,
            receipt_locked,
            parsed_receipt: parsed,
        })
    }

    fn clear_receipt(&mut self) {
        self.stable = [0; 7];
        self.last = PartialReceipt::default();
        self.confirmed = PartialReceipt::default();
        self.locks = FieldLocks::default();
        self.pending_amount = None;
        self.pending_amount_hits = 0;
    }

    fn update_locks(&mut self, partial: &PartialReceipt) {
        agree_text(
            &mut self.stable[0],
            &mut self.confirmed.date_time,
            partial.date_time.as_deref(),
            self.last.date_time.as_deref(),
        );
        agree_text(
            &mut self.stable[1],
            &mut self.confirmed.terminal_id,
            partial.terminal_id.as_deref(),
            self.last.terminal_id.as_deref(),
        );
        agree_text(
            &mut self.stable[2],
            &mut self.confirmed.uti,
            partial.uti.as_deref(),
            self.last.uti.as_deref(),
        );
        agree_text(
            &mut self.stable[3],
            &mut self.confirmed.rrn,
            partial.rrn.as_deref(),
            self.last.rrn.as_deref(),
        );
        agree_text(
            &mut self.stable[4],
            &mut self.confirmed.auth_code,
            partial.auth_code.as_deref(),
            self.last.auth_code.as_deref(),
        );
        agree_text(
            &mut self.stable[5],
            &mut self.confirmed.response_code,
            partial.response_code.as_deref(),
            self.last.response_code.as_deref(),
        );
        match (
            partial.total_amount_cents,
            self.confirmed.total_amount_cents,
        ) {
            (Some(now), Some(prev)) if now == prev => {
                self.stable[6] = self.stable[6].saturating_add(1).max(LOCK_STABLE_FRAMES);
            }
            (Some(now), None) if self.last.total_amount_cents == Some(now) => {
                self.stable[6] = self.stable[6].saturating_add(1);
                if self.stable[6] >= LOCK_STABLE_FRAMES {
                    self.confirmed.total_amount_cents = Some(now);
                }
            }
            (Some(_), None) => self.stable[6] = 1,
            (Some(now), Some(_)) => {
                if self.pending_amount == Some(now) {
                    self.pending_amount_hits = self.pending_amount_hits.saturating_add(1);
                } else {
                    self.pending_amount = Some(now);
                    self.pending_amount_hits = 1;
                }
                if self.pending_amount_hits >= LOCK_STABLE_FRAMES {
                    self.confirmed.total_amount_cents = Some(now);
                    self.stable[6] = LOCK_STABLE_FRAMES;
                    self.pending_amount = None;
                    self.pending_amount_hits = 0;
                }
            }
            (None, _) => {}
        }

        self.locks = FieldLocks {
            date_time: self.confirmed.date_time.is_some() && self.stable[0] >= LOCK_STABLE_FRAMES,
            terminal_id: self.confirmed.terminal_id.is_some()
                && self.stable[1] >= LOCK_STABLE_FRAMES,
            uti: self.confirmed.uti.is_some() && self.stable[2] >= LOCK_STABLE_FRAMES,
            rrn: self.confirmed.rrn.is_some() && self.stable[3] >= LOCK_STABLE_FRAMES,
            auth_code: self.confirmed.auth_code.is_some() && self.stable[4] >= LOCK_STABLE_FRAMES,
            response_code: self.confirmed.response_code.is_some()
                && self.stable[5] >= LOCK_STABLE_FRAMES,
            total_amount_cents: self.confirmed.total_amount_cents.is_some()
                && self.stable[6] >= LOCK_STABLE_FRAMES,
        };
    }

    fn guidance(
        &self,
        input: &ScanFrameInput,
        receipt_locked: bool,
        locked_count: u8,
    ) -> GuidanceArrow {
        if receipt_locked {
            return GuidanceArrow::Locked;
        }

        let width = (input.receipt_right - input.receipt_left).max(0.0);
        let height = (input.receipt_bottom - input.receipt_top).max(0.0);
        let area = width * height;
        let has_box = area > 0.01;

        if input.curl_score >= CURL_FLATTEN_ABOVE {
            return GuidanceArrow::Flatten;
        }
        if !has_box || area < MIN_RECEIPT_AREA {
            return GuidanceArrow::Closer;
        }

        let cx = (input.receipt_left + input.receipt_right) * 0.5;
        let cy = (input.receipt_top + input.receipt_bottom) * 0.5;
        if cx < 0.5 - CENTER_TOLERANCE {
            return GuidanceArrow::Left;
        }
        if cx > 0.5 + CENTER_TOLERANCE {
            return GuidanceArrow::Right;
        }
        if cy < 0.5 - CENTER_TOLERANCE {
            return GuidanceArrow::Up;
        }
        if cy > 0.5 + CENTER_TOLERANCE {
            return GuidanceArrow::Down;
        }
        if input.sharpness < 0.35 || locked_count < 7 {
            return GuidanceArrow::HoldSteady;
        }
        GuidanceArrow::HoldSteady
    }
}

fn agree_text(
    stable: &mut u8,
    confirmed: &mut Option<String>,
    current: Option<&str>,
    previous: Option<&str>,
) {
    match (current, previous) {
        (Some(now), Some(prev)) if now == prev => {
            *stable = stable.saturating_add(1);
            if *stable >= LOCK_STABLE_FRAMES {
                *confirmed = Some(now.to_string());
            }
        }
        (Some(_), _) => *stable = 1,
        // A missed or unreadable frame keeps the confirmed value.
        (None, _) => {}
    }
}

fn identity_conflicts(confirmed: &PartialReceipt, current: &PartialReceipt) -> bool {
    receipt_identity_changed(confirmed, current)
}

fn same_new_receipt(
    confirmed: &PartialReceipt,
    previous: &PartialReceipt,
    current: &PartialReceipt,
) -> bool {
    receipt_identity_changed(confirmed, previous)
        && receipt_identity_changed(confirmed, current)
        && same_identity(previous, current)
}

fn same_identity(left: &PartialReceipt, right: &PartialReceipt) -> bool {
    fn same(a: &Option<String>, b: &Option<String>) -> bool {
        matches!((a, b), (Some(left), Some(right)) if left == right)
    }
    same(&left.uti, &right.uti)
        || same(&left.rrn, &right.rrn)
        || (same(&left.terminal_id, &right.terminal_id)
            && left.total_amount_cents.is_some()
            && left.total_amount_cents == right.total_amount_cents)
}

fn receipt_identity_changed(confirmed: &PartialReceipt, current: &PartialReceipt) -> bool {
    fn differs(left: &Option<String>, right: &Option<String>) -> bool {
        matches!((left, right), (Some(a), Some(b)) if a != b)
    }
    differs(&confirmed.uti, &current.uti)
        || differs(&confirmed.rrn, &current.rrn)
        || differs(&confirmed.terminal_id, &current.terminal_id)
        || matches!(
            (confirmed.total_amount_cents, current.total_amount_cents),
            (Some(a), Some(b)) if a != b
        )
}

impl Default for HudEngine {
    fn default() -> Self {
        Self {
            inner: Mutex::new(HudEngineInner {
                profile_id: ReceiptProfileId::EmvThermalV1,
                stable: [0; 7],
                last: PartialReceipt::default(),
                confirmed: PartialReceipt::default(),
                locks: FieldLocks::default(),
                torch_on: false,
                empty_frames: 0,
                pending_amount: None,
                pending_amount_hits: 0,
            }),
        }
    }
}
