use std::sync::Mutex;

use crate::error::PosmosError;
use crate::pan::MAX_OCR_BYTES;
use crate::parse::extract_partial;
use crate::profile::ReceiptProfileId;
use crate::receipt::{ParsedReceipt, PartialReceipt};
use crate::validate::validate_partial;

const LOCK_STABLE_FRAMES: u8 = 2;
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
    locks: FieldLocks,
    torch_on: bool,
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
                locks: FieldLocks::default(),
                torch_on: false,
            }),
        })
    }

    pub fn reset(&self) -> Result<(), PosmosError> {
        let mut inner = self.inner.lock().map_err(|_| PosmosError::Internal)?;
        inner.stable = [0; 7];
        inner.last = PartialReceipt::default();
        inner.locks = FieldLocks::default();
        inner.torch_on = false;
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

        self.update_locks(&partial);
        self.last = partial;

        let locked_count = self.locks.locked_count();
        let lock_percent = ((locked_count as u16) * 100 / 7) as u8;
        let prompt = if locked_count == 0 {
            "Point at till receipt".to_string()
        } else {
            String::new()
        };

        let parsed = if locked_count == 7 {
            validate_partial(&self.last).ok()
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

    fn update_locks(&mut self, partial: &PartialReceipt) {
        let current = [
            partial.date_time.as_deref(),
            partial.terminal_id.as_deref(),
            partial.uti.as_deref(),
            partial.rrn.as_deref(),
            partial.auth_code.as_deref(),
            partial.response_code.as_deref(),
        ];
        let previous = [
            self.last.date_time.as_deref(),
            self.last.terminal_id.as_deref(),
            self.last.uti.as_deref(),
            self.last.rrn.as_deref(),
            self.last.auth_code.as_deref(),
            self.last.response_code.as_deref(),
        ];

        for i in 0..6 {
            match (current[i], previous[i]) {
                (Some(now), Some(prev)) if now == prev => {
                    self.stable[i] = self.stable[i].saturating_add(1);
                }
                (Some(_), _) => self.stable[i] = 1,
                _ => self.stable[i] = 0,
            }
        }

        match (partial.total_amount_cents, self.last.total_amount_cents) {
            (Some(now), Some(prev)) if now == prev => {
                self.stable[6] = self.stable[6].saturating_add(1);
            }
            (Some(_), _) => self.stable[6] = 1,
            _ => self.stable[6] = 0,
        }

        self.locks = FieldLocks {
            date_time: self.stable[0] >= LOCK_STABLE_FRAMES,
            terminal_id: self.stable[1] >= LOCK_STABLE_FRAMES,
            uti: self.stable[2] >= LOCK_STABLE_FRAMES,
            rrn: self.stable[3] >= LOCK_STABLE_FRAMES,
            auth_code: self.stable[4] >= LOCK_STABLE_FRAMES,
            response_code: self.stable[5] >= LOCK_STABLE_FRAMES,
            total_amount_cents: self.stable[6] >= LOCK_STABLE_FRAMES,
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

impl Default for HudEngine {
    fn default() -> Self {
        Self {
            inner: Mutex::new(HudEngineInner {
                profile_id: ReceiptProfileId::EmvThermalV1,
                stable: [0; 7],
                last: PartialReceipt::default(),
                locks: FieldLocks::default(),
                torch_on: false,
            }),
        }
    }
}
