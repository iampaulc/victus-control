use serde::{Deserialize, Serialize};

/// Hard safety cap for manual fan curves on HP Victus/Omen hardware.
/// NEVER send 100% manual duty commands (known EC freeze hazard on several Victus boards).
pub const MAX_SAFE_FAN_PCT: u8 = 80;

/// Above this temperature, hand control immediately back to HP BIOS automatic thermal management.
pub const EMERGENCY_AUTO_TEMP_C: f32 = 93.0;

/// After emergency handoff at `>= 93 °C`, stay latched in BIOS Auto until temp drops `<= 88 °C`.
pub const EMERGENCY_RECOVERY_TEMP_C: f32 = 88.0;

pub const MAX_HYSTERESIS_C: u8 = 15;
pub const MIN_CURVE_TEMP_C: u8 = 20;
pub const MAX_CURVE_TEMP_C: u8 = 92;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FanCurvePoint {
    pub temp_c: u8,
    pub fan_pct: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FanCurveConfig {
    pub enabled: bool,
    pub points: Vec<FanCurvePoint>,
    pub hysteresis_c: u8,
    pub thermal_policy_sync: bool,
}

impl Default for FanCurveConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            points: default_points(),
            hysteresis_c: 4,
            thermal_policy_sync: false,
        }
    }
}

pub fn default_points() -> Vec<FanCurvePoint> {
    vec![
        FanCurvePoint { temp_c: 40, fan_pct: 25 },
        FanCurvePoint { temp_c: 55, fan_pct: 35 },
        FanCurvePoint { temp_c: 68, fan_pct: 48 },
        FanCurvePoint { temp_c: 78, fan_pct: 65 },
        FanCurvePoint { temp_c: 88, fan_pct: MAX_SAFE_FAN_PCT },
    ]
}

/// Sanitizes curve points: clamps temp to `20..=92`, clamps fan duty to `0..=MAX_SAFE_FAN_PCT`,
/// sorts ascending by temperature, deduplicates temperatures, and enforces non-decreasing duty.
pub fn sanitize_points(points: &[FanCurvePoint]) -> Vec<FanCurvePoint> {
    if points.is_empty() {
        return default_points();
    }
    let mut cleaned: Vec<FanCurvePoint> = points
        .iter()
        .map(|p| FanCurvePoint {
            temp_c: p.temp_c.clamp(MIN_CURVE_TEMP_C, MAX_CURVE_TEMP_C),
            fan_pct: p.fan_pct.min(MAX_SAFE_FAN_PCT),
        })
        .collect();
    cleaned.sort_by_key(|p| p.temp_c);

    let mut result: Vec<FanCurvePoint> = Vec::with_capacity(cleaned.len());
    for pt in cleaned {
        if let Some(last) = result.last_mut() {
            if pt.temp_c <= last.temp_c {
                last.fan_pct = last.fan_pct.max(pt.fan_pct);
                continue;
            }
            // Enforce monotonic non-decreasing duty to prevent inverted curves.
            let mono_pct = pt.fan_pct.max(last.fan_pct).min(MAX_SAFE_FAN_PCT);
            result.push(FanCurvePoint {
                temp_c: pt.temp_c,
                fan_pct: mono_pct,
            });
            continue;
        }
        result.push(pt);
    }
    if result.is_empty() {
        default_points()
    } else {
        result
    }
}

pub fn sanitize_hysteresis(val: u8) -> u8 {
    val.min(MAX_HYSTERESIS_C)
}

pub fn should_handoff_to_auto(temp_c: f32) -> bool {
    !temp_c.is_finite() || temp_c >= EMERGENCY_AUTO_TEMP_C
}

/// Updates the emergency BIOS Auto latch with a 5 °C recovery deadband (`>= 93 °C` latches,
/// stays latched until `<= 88 °C`) so wobble around 93 °C never flaps Auto ↔ manual 80%.
pub fn update_emergency_latch(temp_c: f32, currently_latched: bool) -> bool {
    should_handoff_to_auto(temp_c) || (currently_latched && temp_c > EMERGENCY_RECOVERY_TEMP_C)
}

/// Evaluates an already-sanitized curve without heap allocation.
pub fn evaluate_curve_sanitized(
    temp_c: f32,
    prev_pct: u8,
    prev_temp_c: f32,
    cfg: &FanCurveConfig,
) -> u8 {
    if should_handoff_to_auto(temp_c) {
        return 0;
    }
    let target = interpolate_linear(temp_c, &cfg.points).min(MAX_SAFE_FAN_PCT);
    let hyst = sanitize_hysteresis(cfg.hysteresis_c) as f32;
    if target < prev_pct
        && prev_temp_c.is_finite()
        && prev_temp_c > temp_c
        && (prev_temp_c - temp_c) < hyst
    {
        return prev_pct.min(MAX_SAFE_FAN_PCT);
    }
    target
}

/// Evaluates the safe fan duty % (`0..=MAX_SAFE_FAN_PCT`) for a given temperature with hysteresis.
/// Returns `0` to immediately hand control back to BIOS Auto at `>= EMERGENCY_AUTO_TEMP_C`.
pub fn evaluate_curve(
    temp_c: f32,
    prev_pct: u8,
    prev_temp_c: f32,
    cfg: &FanCurveConfig,
) -> u8 {
    if should_handoff_to_auto(temp_c) {
        return 0;
    }
    let pts = sanitize_points(&cfg.points);
    let target = interpolate_linear(temp_c, &pts).min(MAX_SAFE_FAN_PCT);
    let hyst = sanitize_hysteresis(cfg.hysteresis_c) as f32;

    if target < prev_pct
        && prev_temp_c.is_finite()
        && prev_temp_c > temp_c
        && (prev_temp_c - temp_c) < hyst
    {
        return prev_pct.min(MAX_SAFE_FAN_PCT);
    }

    target
}

fn interpolate_linear(temp_c: f32, pts: &[FanCurvePoint]) -> u8 {
    if pts.is_empty() {
        return 0;
    }
    if temp_c <= pts[0].temp_c as f32 {
        return pts[0].fan_pct.min(MAX_SAFE_FAN_PCT);
    }
    let last = pts[pts.len() - 1];
    if temp_c >= last.temp_c as f32 {
        return last.fan_pct.min(MAX_SAFE_FAN_PCT);
    }

    for pair in pts.windows(2) {
        let a = pair[0];
        let b = pair[1];
        if temp_c >= a.temp_c as f32 && temp_c <= b.temp_c as f32 {
            let span = (b.temp_c - a.temp_c) as f32;
            if span <= 0.0 {
                return b.fan_pct.min(MAX_SAFE_FAN_PCT);
            }
            let t = (temp_c - a.temp_c as f32) / span;
            let pct = a.fan_pct as f32 + t * (b.fan_pct as f32 - a.fan_pct as f32);
            return pct.round().clamp(0.0, MAX_SAFE_FAN_PCT as f32) as u8;
        }
    }

    last.fan_pct.min(MAX_SAFE_FAN_PCT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_curve_respects_safe_ceiling() {
        let cfg = FanCurveConfig::default();
        assert_eq!(cfg.points.len(), 5);
        for p in &cfg.points {
            assert!(p.fan_pct <= MAX_SAFE_FAN_PCT);
            assert!(p.temp_c <= MAX_CURVE_TEMP_C);
        }
    }

    #[test]
    fn sanitize_clamps_sorts_dedups_and_enforces_monotonic() {
        let raw = vec![
            FanCurvePoint { temp_c: 99, fan_pct: 100 },
            FanCurvePoint { temp_c: 10, fan_pct: 30 },
            FanCurvePoint { temp_c: 60, fan_pct: 20 },
            FanCurvePoint { temp_c: 60, fan_pct: 95 },
        ];
        let out = sanitize_points(&raw);
        assert_eq!(out[0], FanCurvePoint { temp_c: 20, fan_pct: 30 });
        assert_eq!(out[1], FanCurvePoint { temp_c: 60, fan_pct: 80 });
        assert_eq!(out[2], FanCurvePoint { temp_c: 92, fan_pct: 80 });
        assert_eq!(sanitize_hysteresis(200), MAX_HYSTERESIS_C);
    }

    #[test]
    fn evaluate_interpolates_smoothly_and_caps_at_80() {
        let cfg = FanCurveConfig::default();
        assert_eq!(evaluate_curve(30.0, 0, 30.0, &cfg), 25);
        assert_eq!(evaluate_curve(47.5, 25, 40.0, &cfg), 30);
        assert_eq!(evaluate_curve(88.0, 65, 78.0, &cfg), 80);
        assert_eq!(evaluate_curve(91.0, 80, 88.0, &cfg), 80);
        assert_eq!(evaluate_curve_sanitized(47.5, 25, 40.0, &cfg), 30);
    }

    #[test]
    fn evaluate_applies_step_down_hysteresis() {
        let cfg = FanCurveConfig {
            hysteresis_c: 4,
            ..Default::default()
        };
        assert_eq!(evaluate_curve(76.0, 65, 78.0, &cfg), 65);
        let down = evaluate_curve(73.0, 65, 78.0, &cfg);
        assert!(down < 65 && down > 48);
    }

    #[test]
    fn emergency_latch_prevents_93c_flapping() {
        assert!(update_emergency_latch(93.0, false));
        assert!(update_emergency_latch(92.9, true));
        assert!(update_emergency_latch(88.1, true));
        assert!(!update_emergency_latch(88.0, true));
        assert!(!update_emergency_latch(85.0, false));
        assert!(update_emergency_latch(f32::NAN, false));
        assert_eq!(evaluate_curve(93.0, 80, 88.0, &FanCurveConfig::default()), 0);
    }
}
