use serde::{Deserialize, Serialize};

/// Hard safety cap for manual fan curves on HP Victus/Omen hardware.
/// NEVER send 100% manual duty commands (known EC freeze hazard on several Victus boards).
pub const MAX_SAFE_FAN_PCT: u8 = 80;

/// Above this temperature, hand control immediately back to HP BIOS automatic thermal management.
pub const EMERGENCY_AUTO_TEMP_C: f32 = 93.0;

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

/// Sanitizes curve points: clamps temp to `20..=95`, clamps fan duty to `0..=MAX_SAFE_FAN_PCT`,
/// sorts ascending by temperature, and enforces strictly increasing temperatures.
pub fn sanitize_points(points: &[FanCurvePoint]) -> Vec<FanCurvePoint> {
    if points.is_empty() {
        return default_points();
    }
    let mut cleaned: Vec<FanCurvePoint> = points
        .iter()
        .map(|p| FanCurvePoint {
            temp_c: p.temp_c.clamp(20, 95),
            fan_pct: p.fan_pct.min(MAX_SAFE_FAN_PCT),
        })
        .collect();
    cleaned.sort_by_key(|p| p.temp_c);

    let mut result: Vec<FanCurvePoint> = Vec::with_capacity(cleaned.len());
    for pt in cleaned {
        if let Some(last) = result.last_mut() {
            if pt.temp_c <= last.temp_c {
                // Keep highest safe duty at duplicate temp (still capped at MAX_SAFE_FAN_PCT).
                last.fan_pct = last.fan_pct.max(pt.fan_pct);
                continue;
            }
        }
        result.push(pt);
    }
    if result.is_empty() {
        default_points()
    } else {
        result
    }
}

pub fn should_handoff_to_auto(temp_c: f32) -> bool {
    !temp_c.is_finite() || temp_c >= EMERGENCY_AUTO_TEMP_C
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

    // Apply deadband hysteresis only when stepping down to prevent audible fan hunting.
    if target < prev_pct
        && prev_temp_c.is_finite()
        && prev_temp_c > temp_c
        && (prev_temp_c - temp_c) < cfg.hysteresis_c as f32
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
        }
    }

    #[test]
    fn sanitize_clamps_sorts_and_dedups() {
        let raw = vec![
            FanCurvePoint { temp_c: 99, fan_pct: 100 },
            FanCurvePoint { temp_c: 10, fan_pct: 5 },
            FanCurvePoint { temp_c: 60, fan_pct: 40 },
            FanCurvePoint { temp_c: 60, fan_pct: 95 },
        ];
        let out = sanitize_points(&raw);
        assert_eq!(out[0], FanCurvePoint { temp_c: 20, fan_pct: 5 });
        assert_eq!(out[1], FanCurvePoint { temp_c: 60, fan_pct: 80 });
        assert_eq!(out[2], FanCurvePoint { temp_c: 95, fan_pct: 80 });
    }

    #[test]
    fn evaluate_interpolates_smoothly_and_caps_at_80() {
        let cfg = FanCurveConfig::default();
        assert_eq!(evaluate_curve(30.0, 0, 30.0, &cfg), 25);
        assert_eq!(evaluate_curve(47.5, 25, 40.0, &cfg), 30);
        assert_eq!(evaluate_curve(88.0, 65, 78.0, &cfg), 80);
        assert_eq!(evaluate_curve(91.0, 80, 88.0, &cfg), 80);
    }

    #[test]
    fn evaluate_applies_step_down_hysteresis() {
        let cfg = FanCurveConfig {
            hysteresis_c: 4,
            ..Default::default()
        };
        // Slight drop from 78°C -> 76°C (< 4°C deadband) holds 65%.
        assert_eq!(evaluate_curve(76.0, 65, 78.0, &cfg), 65);
        // Larger drop from 78°C -> 73°C (>= 4°C) steps down smoothly.
        let down = evaluate_curve(73.0, 65, 78.0, &cfg);
        assert!(down < 65 && down > 48);
    }

    #[test]
    fn emergency_temp_hands_off_to_bios_auto() {
        let cfg = FanCurveConfig::default();
        assert_eq!(evaluate_curve(93.0, 80, 88.0, &cfg), 0);
        assert_eq!(evaluate_curve(97.0, 80, 93.0, &cfg), 0);
        assert_eq!(evaluate_curve(f32::NAN, 50, 60.0, &cfg), 0);
    }
}
