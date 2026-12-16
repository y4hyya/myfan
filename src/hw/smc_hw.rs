//! Real fans through the SMC.
//!
//! Per fan `n`: `FnAc` actual, `FnMn`/`FnMx` range, `FnTg` target (`flt `, writable),
//! `Fnmd` mode (`ui8`, 0 = auto, 1 = manual; `FnMd` on some Macs).

use std::ffi::CString;

use anyhow::{Context, Result, bail};

use super::{FanMode, FanReading, Hardware, Temps, clamp_rpm, is_root};
use crate::smc::{FourCC, Smc, TYPE_FLT, fourcc};

#[derive(Clone, Copy)]
struct FanKeys {
    actual: FourCC,
    min: FourCC,
    max: FourCC,
    target: FourCC,
    mode: Option<FourCC>,
}

struct Sensors {
    cpu: Vec<FourCC>,
    gpu: Vec<FourCC>,
}

pub struct SmcHardware {
    smc: Smc,
    fans: Vec<FanKeys>,
    controllable: bool,
    writable: bool,
    sensors: Option<Sensors>,
    label: String,
}

fn fan_key(n: usize, suffix: &[u8; 2]) -> FourCC {
    fourcc(&[b'F', b'0' + n as u8, suffix[0], suffix[1]])
}

fn plausible_celsius(v: f32) -> bool {
    v > 5.0 && v < 130.0
}

impl SmcHardware {
    pub fn open() -> Result<SmcHardware> {
        let mut smc = Smc::open().context("opening the SMC")?;
        let count = (smc.read_u8(fourcc(b"FNum")).context("reading the fan count")? as usize).min(10);
        let mut fans = Vec::with_capacity(count);
        let mut controllable = count > 0;
        for n in 0..count {
            let mode = [b"md", b"Md"].into_iter().map(|s| fan_key(n, s)).find(|&k| smc.key_info(k).is_ok());
            let target = fan_key(n, b"Tg");
            let target_is_float = smc.key_info(target).is_ok_and(|i| i.data_type == TYPE_FLT && i.size == 4);
            controllable &= mode.is_some() && target_is_float;
            fans.push(FanKeys {
                actual: fan_key(n, b"Ac"),
                min: fan_key(n, b"Mn"),
                max: fan_key(n, b"Mx"),
                target,
                mode,
            });
        }
        Ok(SmcHardware {
            smc,
            fans,
            controllable,
            writable: controllable && is_root(),
            sensors: None,
            label: machine_label(),
        })
    }

    /// Whether this Mac exposes the keys needed to drive its fans (root aside).
    pub fn controllable(&self) -> bool {
        self.controllable
    }

    fn keys(&self, fan: usize) -> Result<FanKeys> {
        self.fans.get(fan).copied().with_context(|| format!("no fan {}", fan + 1))
    }

    fn ensure_writable(&self) -> Result<()> {
        if !self.controllable {
            bail!("this Mac's fans can't be controlled by myfan");
        }
        if !self.writable {
            bail!("changing fan speed needs root");
        }
        Ok(())
    }

    /// Walks every SMC key once and keeps the CPU (`Tp*`) and GPU (`Tg*`) float sensors.
    fn discover_sensors(&mut self) -> Result<Sensors> {
        let mut sensors = Sensors { cpu: Vec::new(), gpu: Vec::new() };
        let count = self.smc.key_count()?;
        for index in 0..count {
            let Ok(key) = self.smc.key_at(index) else { continue };
            let list = match &key.to_be_bytes()[..2] {
                b"Tp" => &mut sensors.cpu,
                b"Tg" => &mut sensors.gpu,
                _ => continue,
            };
            if self.smc.key_info(key).is_ok_and(|i| i.data_type == TYPE_FLT && i.size == 4) {
                list.push(key);
            }
        }
        Ok(sensors)
    }
}

impl Hardware for SmcHardware {
    fn fan_count(&self) -> usize {
        self.fans.len()
    }

    fn read_fan(&mut self, fan: usize) -> Result<FanReading> {
        let k = self.keys(fan)?;
        let mut read = |key| self.smc.read_number(key).map(|v| v as f32);
        let reading = FanReading {
            actual: read(k.actual)?,
            min: read(k.min)?,
            max: read(k.max)?,
            target: read(k.target)?,
            mode: FanMode::Auto,
        };
        let mode = match k.mode {
            Some(key) if self.smc.read_u8(key)? != 0 => FanMode::Manual,
            _ => FanMode::Auto,
        };
        Ok(FanReading { mode, ..reading })
    }

    fn read_temps(&mut self) -> Result<Temps> {
        if self.sensors.is_none() {
            self.sensors = Some(self.discover_sensors()?);
        }
        let Self { smc, sensors: Some(sensors), .. } = self else { unreachable!() };
        let mut read_all = |keys: &[FourCC]| -> Vec<f32> {
            keys.iter().filter_map(|&k| smc.read_f32(k).ok()).filter(|&v| plausible_celsius(v)).collect()
        };
        let cpu = read_all(&sensors.cpu);
        let gpu = read_all(&sensors.gpu);
        Ok(Temps {
            cpu: cpu.into_iter().reduce(f32::max),
            gpu: (!gpu.is_empty()).then(|| gpu.iter().sum::<f32>() / gpu.len() as f32),
        })
    }

    fn set_manual(&mut self, fan: usize, rpm: f32) -> Result<()> {
        self.ensure_writable()?;
        let k = self.keys(fan)?;
        let min = self.smc.read_number(k.min)? as f32;
        let max = self.smc.read_number(k.max)? as f32;
        let mode = k.mode.context("no mode key")?;
        let smc = &mut self.smc;
        write_manual(
            |w| match w {
                KeyWrite::Mode(v) => Ok(smc.write_u8(mode, v)?),
                KeyWrite::Target(rpm) => Ok(smc.write_f32(k.target, rpm)?),
            },
            clamp_rpm(rpm, min, max),
        )
    }

    fn set_auto(&mut self, fan: usize) -> Result<()> {
        self.ensure_writable()?;
        let mode = self.keys(fan)?.mode.context("no mode key")?;
        self.smc.write_u8(mode, 0).context("handing the fan back to macOS")?;
        Ok(())
    }

    fn can_write(&self) -> bool {
        self.writable
    }

    fn label(&self) -> String {
        self.label.clone()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum KeyWrite {
    Mode(u8),
    Target(f32),
}

/// Manual mode first, then the target. If the target can't be written, the fan goes back to
/// auto so it never sits in manual at a stale speed.
fn write_manual(mut write: impl FnMut(KeyWrite) -> Result<()>, rpm: f32) -> Result<()> {
    write(KeyWrite::Mode(1)).context("switching the fan to manual")?;
    if let Err(e) = write(KeyWrite::Target(rpm)) {
        let _ = write(KeyWrite::Mode(0));
        return Err(e.context("setting the fan's target (it was handed back to auto)"));
    }
    Ok(())
}

fn sysctl_string(name: &str) -> Option<String> {
    let name = CString::new(name).ok()?;
    let mut len = 0usize;
    // SAFETY: standard two-call sysctlbyname pattern with a buffer of the reported size.
    unsafe {
        if libc::sysctlbyname(name.as_ptr(), std::ptr::null_mut(), &mut len, std::ptr::null_mut(), 0) != 0 {
            return None;
        }
        let mut buf = vec![0u8; len];
        if libc::sysctlbyname(name.as_ptr(), buf.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) != 0 {
            return None;
        }
        buf.truncate(len);
        while buf.last() == Some(&0) {
            buf.pop();
        }
        String::from_utf8(buf).ok()
    }
}

/// "Apple M5 Pro · Mac17,9", or whatever part of it is available.
fn machine_label() -> String {
    let parts: Vec<String> = ["machdep.cpu.brand_string", "hw.model"].into_iter().filter_map(sysctl_string).collect();
    if parts.is_empty() { "Mac".into() } else { parts.join(" · ") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recorded(fail_on: fn(KeyWrite) -> bool) -> (Result<()>, Vec<KeyWrite>) {
        let mut log = Vec::new();
        let result = write_manual(
            |w| {
                log.push(w);
                if fail_on(w) { Err(anyhow::anyhow!("SMC said no")) } else { Ok(()) }
            },
            5000.0,
        );
        (result, log)
    }

    #[test]
    fn manual_writes_mode_then_target() {
        let (result, log) = recorded(|_| false);
        assert!(result.is_ok());
        assert_eq!(log, vec![KeyWrite::Mode(1), KeyWrite::Target(5000.0)]);
    }

    #[test]
    fn target_failure_rolls_back_mode() {
        let (result, log) = recorded(|w| matches!(w, KeyWrite::Target(_)));
        assert!(result.is_err());
        assert_eq!(log, vec![KeyWrite::Mode(1), KeyWrite::Target(5000.0), KeyWrite::Mode(0)]);
    }

    #[test]
    fn mode_failure_stops_there() {
        let (result, log) = recorded(|w| w == KeyWrite::Mode(1));
        assert!(result.is_err());
        assert_eq!(log, vec![KeyWrite::Mode(1)]);
    }

    #[test]
    #[ignore = "needs the Mac's SMC"]
    fn reads_real_fans() {
        let mut hw = SmcHardware::open().unwrap();
        assert_eq!(hw.fan_count(), 2);
        let fan = hw.read_fan(0).unwrap();
        assert!(fan.min > 0.0 && fan.max > fan.min, "{fan:?}");
        assert!(hw.read_temps().unwrap().cpu.is_some());
        assert!(hw.label().contains("Mac"), "{}", hw.label());
    }
}
