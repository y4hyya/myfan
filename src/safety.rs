//! Getting the fans back to automatic control, whatever happens.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::{Result, bail};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};

use crate::hw::{Hardware, SmcHardware, fan_list, hand_back};

/// Opens a fresh SMC connection and sets every fan to auto. Returns the fan count.
pub fn restore_all_auto() -> Result<usize> {
    let mut hw = SmcHardware::open()?;
    if !hw.can_write() {
        bail!("can't change fan modes without root");
    }
    let count = hw.fan_count();
    let failed: Vec<usize> = (0..count).filter(|&fan| hand_back(&mut hw, fan).is_err()).collect();
    if failed.is_empty() { Ok(count) } else { bail!("{} would not go back to auto", fan_list(&failed)) }
}

/// On panic, hand the fans back to macOS before the usual panic output.
/// Install only when driving real fans as root.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = restore_all_auto();
        previous(info);
    }));
}

/// A flag that flips on SIGINT, SIGTERM or SIGHUP (closing the terminal or tmux pane).
/// Registering replaces the default "die now" behavior, so the caller must poll it.
pub fn shutdown_flag() -> Result<Arc<AtomicBool>> {
    let flag = Arc::new(AtomicBool::new(false));
    for signal in [SIGINT, SIGTERM, SIGHUP] {
        signal_hook::flag::register(signal, Arc::clone(&flag))?;
    }
    Ok(flag)
}
