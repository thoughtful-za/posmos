use std::collections::HashMap;
use std::sync::Mutex;

use crate::error::PosmosError;
use crate::pan::MAX_OCR_BYTES;
use crate::parse::extract_partial;
use crate::profile::ReceiptProfileId;
use crate::receipt::{ParsedReceipt, PartialReceipt};
use crate::validate::validate_partial;

const LOCK_VOTES: u32 = 4;
const LOCK_SPAN_MS: u64 = 600;
const VOTE_GAP_MS: u64 = 150;
const AUTO_FRAME_MS: u64 = 200;
const FOREIGN_FRAMES: u8 = 3;
const TORCH_ON_BELOW: f32 = 0.32;
const TORCH_STARTUP_MS: u64 = 800;
const TORCH_DARK_MS: u64 = 400;
const TORCH_SETTLE_MS: u64 = 1_500;
const MORE_LIGHT_HOLD_MS: u64 = 500;
const MORE_LIGHT_CLEAR_ABOVE: f32 = 0.44;
const CURL_FLATTEN_ABOVE: f32 = 0.45;
const MIN_RECEIPT_AREA: f32 = 0.22;
const CENTER_TOLERANCE: f32 = 0.12;
const EDGE_CUT: f32 = 0.03;
const ARROW_HOLD_MS: u64 = 700;

/// Directional HUD guidance for aligning a thermal slip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum GuidanceArrow {
    Up,
    Down,
    Left,
    Right,
    Flatten,
    Closer,
    Back,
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

/// One OCR line in upright normalised coordinates, origin at the top left.
#[derive(Debug, Clone, uniffi::Record)]
pub struct OcrLine {
    pub text: String,
    pub top: f32,
    pub bottom: f32,
    pub left: f32,
    pub right: f32,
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
    /// Capture time in milliseconds. `0` lets the engine space frames itself.
    pub captured_at_ms: u64,
    /// OCR lines already read, used only to point at missing fields.
    pub ocr_lines: Vec<OcrLine>,
}

/// Live HUD snapshot consumed by the iOS and Android SDKs.
#[derive(Debug, Clone, uniffi::Record)]
pub struct ScanFrameState {
    pub lock_percent: u8,
    pub field_locks: FieldLocks,
    pub guidance: GuidanceArrow,
    pub torch_recommended: bool,
    /// True when the picture stays too dark after the torch has been asked for.
    pub needs_more_light: bool,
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

#[derive(Clone, Default)]
struct Candidate {
    votes: u32,
    first_ms: u64,
    last_vote_ms: u64,
}

#[derive(Clone, Default)]
struct FieldBook {
    candidates: HashMap<String, Candidate>,
    found: bool,
    locked_value: Option<String>,
}

struct HudEngineInner {
    profile_id: ReceiptProfileId,
    fields: [FieldBook; 7],
    sightings: Vec<[Option<String>; 7]>,
    torch_on: bool,
    scan_started_ms: Option<u64>,
    dark_since_ms: Option<u64>,
    torch_asked_at_ms: Option<u64>,
    needs_more_light: bool,
    still_dark_since_ms: Option<u64>,
    bright_since_ms: Option<u64>,
    shown_percent: u8,
    clock_ms: u64,
    foreign_streak: u8,
    foreign_uti: Option<String>,
    foreign_rrn: Option<String>,
    guidance: GuidanceArrow,
    guidance_since_ms: u64,
    pending_guidance: Option<GuidanceArrow>,
    pending_since_ms: u64,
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
            inner: Mutex::new(HudEngineInner::fresh(profile_id)),
        })
    }

    pub fn reset(&self) -> Result<(), PosmosError> {
        let mut inner = self.inner.lock().map_err(|_| PosmosError::Internal)?;
        let profile = inner.profile_id;
        let torch = inner.torch_on;
        let scan_started_ms = inner.scan_started_ms;
        let dark_since_ms = inner.dark_since_ms;
        let torch_asked_at_ms = inner.torch_asked_at_ms;
        let needs_more_light = inner.needs_more_light;
        let still_dark_since_ms = inner.still_dark_since_ms;
        let bright_since_ms = inner.bright_since_ms;
        let clock = inner.clock_ms;
        *inner = HudEngineInner::fresh(profile);
        inner.torch_on = torch;
        inner.scan_started_ms = scan_started_ms;
        inner.dark_since_ms = dark_since_ms;
        inner.torch_asked_at_ms = torch_asked_at_ms;
        inner.needs_more_light = needs_more_light;
        inner.still_dark_since_ms = still_dark_since_ms;
        inner.bright_since_ms = bright_since_ms;
        inner.clock_ms = clock;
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
    fn fresh(profile_id: ReceiptProfileId) -> Self {
        Self {
            profile_id,
            fields: std::array::from_fn(|_| FieldBook::default()),
            sightings: Vec::new(),
            torch_on: false,
            scan_started_ms: None,
            dark_since_ms: None,
            torch_asked_at_ms: None,
            needs_more_light: false,
            still_dark_since_ms: None,
            bright_since_ms: None,
            shown_percent: 0,
            clock_ms: 0,
            foreign_streak: 0,
            foreign_uti: None,
            foreign_rrn: None,
            guidance: GuidanceArrow::Closer,
            guidance_since_ms: 0,
            pending_guidance: None,
            pending_since_ms: 0,
        }
    }

    /// The torch ignores camera start-up, then needs sustained darkness.
    /// Once on, it stays on for the rest of the scan.
    fn update_torch(&mut self, luminance: f32, now: u64) {
        if self.torch_on {
            return;
        }
        let started = *self.scan_started_ms.get_or_insert(now);
        if now.saturating_sub(started) < TORCH_STARTUP_MS {
            self.dark_since_ms = None;
            return;
        }
        if luminance <= TORCH_ON_BELOW {
            let since = *self.dark_since_ms.get_or_insert(now);
            if now.saturating_sub(since) >= TORCH_DARK_MS {
                self.torch_on = true;
                self.torch_asked_at_ms = Some(now);
            }
        } else {
            self.dark_since_ms = None;
        }
    }

    /// After the torch has been asked for, a picture that stays dark means the
    /// user needs more light. This uses the measured luminance only.
    fn update_more_light(&mut self, luminance: f32, now: u64, scan_done: bool) {
        if scan_done || !self.torch_on {
            self.needs_more_light = false;
            self.still_dark_since_ms = None;
            self.bright_since_ms = None;
            return;
        }
        let Some(asked) = self.torch_asked_at_ms else {
            return;
        };
        if now.saturating_sub(asked) < TORCH_SETTLE_MS {
            self.still_dark_since_ms = None;
            self.bright_since_ms = None;
            return;
        }
        if self.needs_more_light {
            if luminance >= MORE_LIGHT_CLEAR_ABOVE {
                let since = *self.bright_since_ms.get_or_insert(now);
                if now.saturating_sub(since) >= MORE_LIGHT_HOLD_MS {
                    self.needs_more_light = false;
                    self.bright_since_ms = None;
                    self.still_dark_since_ms = None;
                }
            } else {
                self.bright_since_ms = None;
            }
            return;
        }
        if luminance <= TORCH_ON_BELOW {
            let since = *self.still_dark_since_ms.get_or_insert(now);
            if now.saturating_sub(since) >= MORE_LIGHT_HOLD_MS {
                self.needs_more_light = true;
            }
        } else {
            self.still_dark_since_ms = None;
        }
    }

    fn process(&mut self, input: ScanFrameInput) -> Result<ScanFrameState, PosmosError> {
        let now = if input.captured_at_ms == 0 {
            self.clock_ms = self.clock_ms.saturating_add(AUTO_FRAME_MS);
            self.clock_ms
        } else {
            self.clock_ms = input.captured_at_ms;
            input.captured_at_ms
        };
        self.update_torch(input.mean_luminance.clamp(0.0, 1.0), now);

        let partial = if input.ocr_text.trim().is_empty() {
            PartialReceipt::default()
        } else {
            extract_partial(&input.ocr_text, self.profile_id).unwrap_or_default()
        };
        let values = field_values(&partial);

        if values.iter().any(Option::is_some) {
            if self.is_foreign(&values) {
                if self.same_foreign_identity(&values) {
                    self.foreign_streak = self.foreign_streak.saturating_add(1);
                } else {
                    self.foreign_streak = 1;
                    self.foreign_uti = values[2].clone();
                    self.foreign_rrn = values[3].clone();
                }
                if self.foreign_streak >= FOREIGN_FRAMES {
                    let profile = self.profile_id;
                    let torch = self.torch_on;
                    let scan_started_ms = self.scan_started_ms;
                    let dark_since_ms = self.dark_since_ms;
                    let torch_asked_at_ms = self.torch_asked_at_ms;
                    let needs_more_light = self.needs_more_light;
                    let still_dark_since_ms = self.still_dark_since_ms;
                    let bright_since_ms = self.bright_since_ms;
                    let clock = self.clock_ms;
                    *self = Self::fresh(profile);
                    self.torch_on = torch;
                    self.scan_started_ms = scan_started_ms;
                    self.dark_since_ms = dark_since_ms;
                    self.torch_asked_at_ms = torch_asked_at_ms;
                    self.needs_more_light = needs_more_light;
                    self.still_dark_since_ms = still_dark_since_ms;
                    self.bright_since_ms = bright_since_ms;
                    self.clock_ms = clock;
                    self.record(&values, now);
                }
            } else {
                if self.matches_current(&values) || self.matches_locked_links(&values) {
                    self.foreign_streak = 0;
                    self.foreign_uti = None;
                    self.foreign_rrn = None;
                }
                self.record(&values, now);
            }
        }

        self.refresh_locks();
        let found = self.found_locks();
        let found_count = found.locked_count();
        let disputed = self.any_disputed();
        let chained = self.values_are_chained();
        let confirmed = self.confirmed_receipt();
        let parsed = if found_count == 7 && !disputed && chained && self.foreign_streak == 0 {
            validate_partial(&confirmed).ok()
        } else {
            None
        };
        let receipt_locked = parsed.is_some();
        let raw_percent = if receipt_locked {
            100
        } else {
            ((found_count.min(6) as u16) * 100 / 7) as u8
        };
        if raw_percent > self.shown_percent {
            self.shown_percent = raw_percent;
        }
        // Hold the last step until submit is ready, unless 100 was already shown.
        // A later dispute keeps the percentage and withholds submit.
        let lock_percent = if receipt_locked || self.shown_percent == 100 {
            if receipt_locked {
                self.shown_percent = 100;
            }
            self.shown_percent.max(if receipt_locked {
                100
            } else {
                self.shown_percent
            })
        } else {
            self.shown_percent.min(85)
        };

        self.update_more_light(
            input.mean_luminance.clamp(0.0, 1.0),
            now,
            receipt_locked || found_count == 7,
        );
        let prompt = if found_count == 0 {
            "Point at till receipt".to_string()
        } else {
            String::new()
        };
        let wanted = self.choose_guidance(&input, receipt_locked, &found, chained);
        let guidance = self.stabilize_guidance(wanted, now);

        Ok(ScanFrameState {
            lock_percent,
            field_locks: found,
            guidance,
            torch_recommended: self.torch_on,
            needs_more_light: self.needs_more_light,
            prompt,
            receipt_locked,
            parsed_receipt: parsed,
        })
    }

    fn record(&mut self, values: &[Option<String>; 7], now: u64) {
        self.sightings.push(values.clone());
        for (index, value) in values.iter().enumerate() {
            let Some(value) = value else { continue };
            let book = &mut self.fields[index];
            let entry = book.candidates.entry(value.clone()).or_default();
            if entry.votes == 0 || now.saturating_sub(entry.last_vote_ms) >= VOTE_GAP_MS {
                if entry.votes == 0 {
                    entry.first_ms = now;
                }
                entry.votes = entry.votes.saturating_add(1);
                entry.last_vote_ms = now;
            }
        }
    }

    fn refresh_locks(&mut self) {
        for book in &mut self.fields {
            if let Some((value, _)) = leader(book) {
                if candidate_leads(book, &value) {
                    book.found = true;
                    book.locked_value = Some(value);
                }
            }
        }
    }

    fn found_locks(&self) -> FieldLocks {
        FieldLocks {
            date_time: self.fields[0].found,
            terminal_id: self.fields[1].found,
            uti: self.fields[2].found,
            rrn: self.fields[3].found,
            auth_code: self.fields[4].found,
            response_code: self.fields[5].found,
            total_amount_cents: self.fields[6].found,
        }
    }

    fn any_disputed(&self) -> bool {
        self.fields.iter().any(|book| {
            book.found
                && book
                    .locked_value
                    .as_ref()
                    .is_none_or(|value| !candidate_leads(book, value))
        })
    }

    fn confirmed_receipt(&self) -> PartialReceipt {
        PartialReceipt {
            date_time: self.fields[0].locked_value.clone(),
            terminal_id: self.fields[1].locked_value.clone(),
            uti: self.fields[2].locked_value.clone(),
            rrn: self.fields[3].locked_value.clone(),
            auth_code: self.fields[4].locked_value.clone(),
            response_code: self.fields[5].locked_value.clone(),
            total_amount_cents: self.fields[6]
                .locked_value
                .as_ref()
                .and_then(|value| value.parse().ok()),
            masked_pan_last4: None,
            tsn: None,
        }
    }

    fn current_identity(&self) -> (Option<String>, Option<String>) {
        (
            leader(&self.fields[2]).map(|(value, _)| value),
            leader(&self.fields[3]).map(|(value, _)| value),
        )
    }

    fn matches_current(&self, values: &[Option<String>; 7]) -> bool {
        let (uti, rrn) = self.current_identity();
        matches_identity(values, uti.as_deref(), rrn.as_deref())
    }

    fn same_foreign_identity(&self, values: &[Option<String>; 7]) -> bool {
        matches_identity(
            values,
            self.foreign_uti.as_deref(),
            self.foreign_rrn.as_deref(),
        )
    }

    /// A frame that agrees with a locked UTI, RRN, auth code or date/time, and
    /// conflicts with none of those locked fields, is still this receipt.
    fn matches_locked_links(&self, values: &[Option<String>; 7]) -> bool {
        let mut matched = false;
        for index in [0usize, 2, 3, 4] {
            let Some(locked) = self.fields[index].locked_value.as_deref() else {
                continue;
            };
            let Some(seen) = values[index].as_deref() else {
                continue;
            };
            if locked != seen {
                return false;
            }
            matched = true;
        }
        matched
    }

    fn is_foreign(&self, values: &[Option<String>; 7]) -> bool {
        let (uti, rrn) = self.current_identity();
        if uti.is_none() && rrn.is_none() {
            return false;
        }
        if self.matches_current(values) {
            return false;
        }
        let uti_differs = differs(values[2].as_deref(), uti.as_deref());
        let rrn_differs = differs(values[3].as_deref(), rrn.as_deref());
        if !uti_differs && !rrn_differs {
            return false;
        }
        // Both identity fields changing is already a different receipt. One
        // changed identity field also needs another transaction field to differ,
        // so a single misread cannot clear the scan.
        if uti_differs && rrn_differs {
            return true;
        }
        (0..7).any(|index| {
            if index == 2 || index == 3 {
                return false;
            }
            let current = self.fields[index]
                .locked_value
                .clone()
                .or_else(|| leader(&self.fields[index]).map(|(value, _)| value));
            differs(values[index].as_deref(), current.as_deref())
        })
    }

    /// Link fields are UTI, RRN, auth code and date/time. Terminal, amount and
    /// response code may repeat across receipts, so they cannot join two groups.
    fn values_are_chained(&self) -> bool {
        let locked: Vec<(usize, String)> = self
            .fields
            .iter()
            .enumerate()
            .filter_map(|(index, book)| book.locked_value.clone().map(|value| (index, value)))
            .collect();
        if locked.len() != 7 {
            return false;
        }
        let mut parent: Vec<usize> = (0..7).collect();
        let link = |index: usize| matches!(index, 0 | 2 | 3 | 4);

        for sighting in &self.sightings {
            let present: Vec<usize> = (0..7)
                .filter(|index| {
                    sighting[*index].as_ref()
                        == locked.iter().find(|(i, _)| i == index).map(|(_, v)| v)
                })
                .collect();
            let link_present: Vec<usize> = present
                .iter()
                .copied()
                .filter(|index| link(*index))
                .collect();
            if let Some((&first, rest)) = link_present.split_first() {
                for other in rest {
                    union(&mut parent, first, *other);
                }
            }
        }
        // A non-link field may attach to a link group, but it must not join two
        // groups. Terminal, amount and response code can repeat across receipts.
        let mut attached = [false; 7];
        for index in 0..7 {
            if link(index) {
                attached[index] = true;
                continue;
            }
            let mut roots = Vec::new();
            for sighting in &self.sightings {
                let value = locked
                    .iter()
                    .find(|(locked_index, _)| *locked_index == index)
                    .map(|(_, value)| value);
                if sighting[index].as_ref() != value {
                    continue;
                }
                for link_index in [0usize, 2, 3, 4] {
                    let link_value = locked
                        .iter()
                        .find(|(locked_index, _)| *locked_index == link_index)
                        .map(|(_, value)| value);
                    if sighting[link_index].as_ref() == link_value {
                        let root = find(&mut parent, link_index);
                        if !roots.contains(&root) {
                            roots.push(root);
                        }
                    }
                }
            }
            if roots.len() == 1 {
                union(&mut parent, roots[0], index);
                attached[index] = true;
            }
        }
        if attached.iter().any(|value| !value) {
            return false;
        }
        let root = find(&mut parent, 0);
        (1..7).all(|index| find(&mut parent, index) == root)
    }

    fn choose_guidance(
        &self,
        input: &ScanFrameInput,
        receipt_locked: bool,
        found: &FieldLocks,
        chained: bool,
    ) -> GuidanceArrow {
        if receipt_locked {
            return GuidanceArrow::Locked;
        }
        if found.locked_count() == 7 && !chained {
            return GuidanceArrow::Back;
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

        let cut_top = input.receipt_top <= EDGE_CUT;
        let cut_bottom = input.receipt_bottom >= 1.0 - EDGE_CUT;
        let cut_left = input.receipt_left <= EDGE_CUT;
        let cut_right = input.receipt_right >= 1.0 - EDGE_CUT;
        if (cut_top && cut_bottom) || (cut_left && cut_right) {
            return GuidanceArrow::Back;
        }

        if let Some(direction) =
            missing_direction(input, found, cut_top, cut_bottom, cut_left, cut_right)
        {
            return direction;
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
        GuidanceArrow::HoldSteady
    }

    fn stabilize_guidance(&mut self, wanted: GuidanceArrow, now: u64) -> GuidanceArrow {
        if wanted == GuidanceArrow::Locked {
            self.guidance = wanted;
            self.guidance_since_ms = now;
            self.pending_guidance = None;
            return self.guidance;
        }
        if self.guidance_since_ms == 0 {
            self.guidance = wanted;
            self.guidance_since_ms = now;
            return self.guidance;
        }
        if wanted == self.guidance {
            self.pending_guidance = None;
            return self.guidance;
        }
        if self.pending_guidance != Some(wanted) {
            self.pending_guidance = Some(wanted);
            self.pending_since_ms = now;
        }
        let held = now.saturating_sub(self.guidance_since_ms) >= ARROW_HOLD_MS;
        let agreed = now.saturating_sub(self.pending_since_ms) >= 250;
        if held && agreed {
            self.guidance = wanted;
            self.guidance_since_ms = now;
            self.pending_guidance = None;
        }
        self.guidance
    }
}

fn field_values(partial: &PartialReceipt) -> [Option<String>; 7] {
    [
        partial.date_time.clone(),
        partial.terminal_id.clone(),
        partial.uti.clone(),
        partial.rrn.clone(),
        partial.auth_code.clone(),
        partial.response_code.clone(),
        partial.total_amount_cents.map(|value| value.to_string()),
    ]
}

fn leader(book: &FieldBook) -> Option<(String, u32)> {
    let mut best: Option<(&String, u32)> = None;
    for (value, candidate) in &book.candidates {
        match best {
            None => best = Some((value, candidate.votes)),
            Some((_, votes)) if candidate.votes > votes => {
                best = Some((value, candidate.votes));
            }
            Some((current, votes)) if candidate.votes == votes && value < current => {
                best = Some((value, candidate.votes));
            }
            _ => {}
        }
    }
    best.map(|(value, votes)| (value.clone(), votes))
}

fn candidate_leads(book: &FieldBook, value: &str) -> bool {
    let Some(best) = book.candidates.get(value) else {
        return false;
    };
    let mut second = 0;
    let mut others = 0;
    let mut tied = false;
    for (other, candidate) in &book.candidates {
        if other == value {
            continue;
        }
        others += candidate.votes;
        if candidate.votes > second {
            second = candidate.votes;
            tied = false;
        }
        if candidate.votes == best.votes {
            tied = true;
        }
    }
    if tied || best.votes == second {
        return false;
    }
    let span_ok = best.last_vote_ms.saturating_sub(best.first_ms) >= LOCK_SPAN_MS;
    if others == 0 {
        return best.votes >= LOCK_VOTES && span_ok;
    }
    let total = best.votes + others;
    best.votes >= 6
        && span_ok
        && best.votes >= second.saturating_add(5)
        && best.votes >= second.saturating_mul(3)
        && best.votes * 2 > total
}

fn differs(current: Option<&str>, known: Option<&str>) -> bool {
    matches!((current, known), (Some(left), Some(right)) if left != right)
}

fn matches_identity(values: &[Option<String>; 7], uti: Option<&str>, rrn: Option<&str>) -> bool {
    matches!((values[2].as_deref(), uti), (Some(left), Some(right)) if left == right)
        || matches!((values[3].as_deref(), rrn), (Some(left), Some(right)) if left == right)
}

fn find(parent: &mut [usize], index: usize) -> usize {
    if parent[index] != index {
        parent[index] = find(parent, parent[index]);
    }
    parent[index]
}

fn union(parent: &mut [usize], left: usize, right: usize) {
    let left = find(parent, left);
    let right = find(parent, right);
    if left != right {
        parent[right] = left;
    }
}

fn missing_direction(
    input: &ScanFrameInput,
    found: &FieldLocks,
    cut_top: bool,
    cut_bottom: bool,
    cut_left: bool,
    cut_right: bool,
) -> Option<GuidanceArrow> {
    let missing = missing_fields(found);
    if missing.is_empty() {
        return None;
    }
    let seen = seen_field_bands(input);
    if missing
        .iter()
        .any(|field| seen.iter().any(|seen_field| seen_field == field))
    {
        return Some(GuidanceArrow::HoldSteady);
    }
    let seen_ranks: Vec<u8> = seen.iter().map(|field| field_rank(field)).collect();
    let missing_below = seen_ranks
        .iter()
        .max()
        .is_some_and(|seen_max| missing.iter().any(|field| field_rank(field) > *seen_max));
    let missing_above = seen_ranks
        .iter()
        .min()
        .is_some_and(|seen_min| missing.iter().any(|field| field_rank(field) < *seen_min));
    if (cut_bottom && (missing_below || seen_ranks.is_empty())) || missing_below {
        return Some(GuidanceArrow::Down);
    }
    if (cut_top && (missing_above || seen_ranks.is_empty())) || missing_above {
        return Some(GuidanceArrow::Up);
    }
    if cut_left && !cut_right {
        return Some(GuidanceArrow::Left);
    }
    if cut_right && !cut_left {
        return Some(GuidanceArrow::Right);
    }
    None
}

fn missing_fields(found: &FieldLocks) -> Vec<&'static str> {
    let mut missing = Vec::new();
    if !found.date_time {
        missing.push("date");
    }
    if !found.terminal_id {
        missing.push("terminal");
    }
    if !found.uti {
        missing.push("uti");
    }
    if !found.rrn {
        missing.push("rrn");
    }
    if !found.auth_code {
        missing.push("auth");
    }
    if !found.response_code {
        missing.push("response");
    }
    if !found.total_amount_cents {
        missing.push("amount");
    }
    missing
}

fn field_rank(field: &str) -> u8 {
    match field {
        "date" => 0,
        "terminal" => 1,
        "uti" => 2,
        "rrn" => 3,
        "auth" => 4,
        "response" => 5,
        _ => 6,
    }
}

fn seen_field_bands(input: &ScanFrameInput) -> Vec<&'static str> {
    let profile = crate::profile::profile_for(ReceiptProfileId::EmvThermalV1);
    let mut seen = Vec::new();
    for line in &input.ocr_lines {
        let text = line.text.to_ascii_uppercase();
        if contains_label(&text, profile.date_labels)
            || contains_label(&text, profile.time_labels)
            || contains_label(&text, profile.datetime_labels)
        {
            seen.push("date");
        }
        if contains_label(&text, profile.terminal_labels) {
            seen.push("terminal");
        }
        if contains_label(&text, profile.uti_labels) {
            seen.push("uti");
        }
        if contains_label(&text, profile.rrn_labels) {
            seen.push("rrn");
        }
        if contains_label(&text, profile.auth_labels) {
            seen.push("auth");
        }
        if contains_label(&text, profile.response_labels) {
            seen.push("response");
        }
        if contains_label(&text, profile.amount_labels) {
            seen.push("amount");
        }
    }
    seen
}

fn contains_label(text: &str, labels: &[&str]) -> bool {
    labels.iter().any(|label| text.contains(label))
}

impl Default for HudEngine {
    fn default() -> Self {
        Self {
            inner: Mutex::new(HudEngineInner::fresh(ReceiptProfileId::EmvThermalV1)),
        }
    }
}
