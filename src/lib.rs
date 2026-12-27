pub mod autostart;
pub mod cli;
pub mod config;
pub mod display;
pub mod hardware;
pub mod i18n;
pub mod power;
pub mod telemetry;
pub mod ui;

pub use autostart::{is_autostart_enabled, set_autostart};
pub use config::AppConfig;
pub use display::{current_refresh_hz, set_refresh_hz, supported_refresh_hz};
pub use hardware::{detect_hardware, read_power_status, HardwareInfo, PowerSource, PowerStatusInfo};
pub use i18n::{strings, Lang, Strings};
pub use power::{
    apply_mode, detect_current_mode, handle_power_source_change, mode_hint, mode_label,
    read_power_state, PowerMode, PowerState,
};
pub use telemetry::{is_dgpu_sleeping_d3, GpuState, TelemetrySampler, TelemetrySnapshot};
