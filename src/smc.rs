//! Thin access to the AppleSMC user client through IOKit.
//!
//! Only the four commands this app needs: read key info, read bytes, write bytes and
//! read the key at an index. Reads work for any user; writes need root.

use std::collections::HashMap;
use std::ffi::{c_char, c_void};
use std::fmt;

/// An SMC key or type code: four ASCII bytes, big-endian.
pub type FourCC = u32;

pub const fn fourcc(s: &[u8; 4]) -> FourCC {
    ((s[0] as u32) << 24) | ((s[1] as u32) << 16) | ((s[2] as u32) << 8) | (s[3] as u32)
}

pub fn fourcc_to_string(k: FourCC) -> String {
    k.to_be_bytes()
        .iter()
        .map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { '?' })
        .collect()
}

pub const TYPE_FLT: FourCC = fourcc(b"flt ");
pub const TYPE_UI8: FourCC = fourcc(b"ui8 ");
pub const TYPE_UI16: FourCC = fourcc(b"ui16");
pub const TYPE_UI32: FourCC = fourcc(b"ui32");
pub const TYPE_SP78: FourCC = fourcc(b"sp78");
pub const TYPE_FPE2: FourCC = fourcc(b"fpe2");
pub const TYPE_FLAG: FourCC = fourcc(b"flag");

/// Decodes a numeric SMC value. `flt ` is little-endian; integer and fixed-point
/// types are big-endian. Returns `None` for unknown types or short buffers.
pub fn decode_number(data_type: FourCC, bytes: &[u8]) -> Option<f64> {
    let be16 = || Some(u16::from_be_bytes([*bytes.first()?, *bytes.get(1)?]));
    let four = || -> Option<[u8; 4]> { bytes.get(..4)?.try_into().ok() };
    match data_type {
        TYPE_FLT => four().map(|b| f32::from_le_bytes(b) as f64),
        TYPE_UI8 | TYPE_FLAG => bytes.first().map(|&b| b as f64),
        TYPE_UI16 => be16().map(f64::from),
        TYPE_UI32 => four().map(|b| u32::from_be_bytes(b) as f64),
        TYPE_SP78 => be16().map(|v| v as i16 as f64 / 256.0),
        TYPE_FPE2 => be16().map(|v| v as f64 / 4.0),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyInfo {
    pub size: u32,
    pub data_type: FourCC,
    pub attributes: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SmcError {
    ServiceNotFound,
    Open(i32),
    NotPrivileged,
    KeyNotFound(FourCC),
    Call(i32),
    Status(u8),
    Type { key: FourCC, found: FourCC },
}

impl fmt::Display for SmcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SmcError::ServiceNotFound => write!(f, "AppleSMC service not found"),
            SmcError::Open(kr) => write!(f, "could not open AppleSMC (0x{:08x})", *kr as u32),
            SmcError::NotPrivileged => write!(f, "not permitted, needs root"),
            SmcError::KeyNotFound(k) => write!(f, "SMC key {} not found", fourcc_to_string(*k)),
            SmcError::Call(kr) => write!(f, "SMC call failed (0x{:08x})", *kr as u32),
            SmcError::Status(s) => write!(f, "SMC returned status 0x{s:02x}"),
            SmcError::Type { key, found } => write!(
                f,
                "SMC key {} has unexpected type {}",
                fourcc_to_string(*key),
                fourcc_to_string(*found)
            ),
        }
    }
}

impl std::error::Error for SmcError {}

// The struct the AppleSMC user client expects. Layout must match the kernel's (80 bytes).
#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
struct SmcVersion {
    major: u8,
    minor: u8,
    build: u8,
    reserved: u8,
    release: u16,
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
struct SmcPLimit {
    version: u16,
    length: u16,
    cpu: u32,
    gpu: u32,
    mem: u32,
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
struct SmcKeyInfo {
    size: u32,
    data_type: u32,
    attributes: u8,
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
struct SmcParam {
    key: u32,
    vers: SmcVersion,
    p_limit: SmcPLimit,
    key_info: SmcKeyInfo,
    result: u8,
    status: u8,
    data8: u8,
    data32: u32,
    bytes: [u8; 32],
}

const KERNEL_INDEX_SMC: u32 = 2;
const CMD_READ_BYTES: u8 = 5;
const CMD_WRITE_BYTES: u8 = 6;
const CMD_READ_INDEX: u8 = 8;
const CMD_READ_KEYINFO: u8 = 9;
const STATUS_KEY_NOT_FOUND: u8 = 0x84;
const KIO_RETURN_NOT_PRIVILEGED: i32 = 0xE000_02C1_u32 as i32;

type MachPort = u32;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> *mut c_void;
    fn IOServiceGetMatchingService(main_port: MachPort, matching: *mut c_void) -> MachPort;
    fn IOServiceOpen(service: MachPort, owning_task: MachPort, kind: u32, connect: *mut MachPort) -> i32;
    fn IOServiceClose(connect: MachPort) -> i32;
    fn IOObjectRelease(object: MachPort) -> i32;
    fn IOConnectCallStructMethod(
        connection: MachPort,
        selector: u32,
        input: *const c_void,
        input_size: usize,
        output: *mut c_void,
        output_size: *mut usize,
    ) -> i32;
}

unsafe extern "C" {
    static mach_task_self_: MachPort;
}

fn check_status(key: FourCC, status: u8) -> Result<(), SmcError> {
    match status {
        0 => Ok(()),
        STATUS_KEY_NOT_FOUND => Err(SmcError::KeyNotFound(key)),
        s => Err(SmcError::Status(s)),
    }
}

/// An open connection to the AppleSMC user client. Closed on drop.
pub struct Smc {
    conn: MachPort,
    cache: HashMap<FourCC, KeyInfo>,
}

impl Smc {
    pub fn open() -> Result<Smc, SmcError> {
        // SAFETY: plain IOKit calls; IOServiceGetMatchingService consumes `matching`.
        unsafe {
            let matching = IOServiceMatching(c"AppleSMC".as_ptr());
            if matching.is_null() {
                return Err(SmcError::ServiceNotFound);
            }
            let service = IOServiceGetMatchingService(0, matching);
            if service == 0 {
                return Err(SmcError::ServiceNotFound);
            }
            let mut conn: MachPort = 0;
            let kr = IOServiceOpen(service, mach_task_self_, 0, &mut conn);
            IOObjectRelease(service);
            if kr != 0 {
                return Err(SmcError::Open(kr));
            }
            Ok(Smc { conn, cache: HashMap::new() })
        }
    }

    fn call(&self, input: &SmcParam) -> Result<SmcParam, SmcError> {
        let mut output = SmcParam::default();
        let mut output_size = size_of::<SmcParam>();
        // SAFETY: both pointers reference live, correctly sized `SmcParam`s.
        let kr = unsafe {
            IOConnectCallStructMethod(
                self.conn,
                KERNEL_INDEX_SMC,
                (input as *const SmcParam).cast(),
                size_of::<SmcParam>(),
                (&mut output as *mut SmcParam).cast(),
                &mut output_size,
            )
        };
        match kr {
            0 => Ok(output),
            KIO_RETURN_NOT_PRIVILEGED => Err(SmcError::NotPrivileged),
            other => Err(SmcError::Call(other)),
        }
    }

    pub fn key_info(&mut self, key: FourCC) -> Result<KeyInfo, SmcError> {
        if let Some(info) = self.cache.get(&key) {
            return Ok(*info);
        }
        let out = self.call(&SmcParam { key, data8: CMD_READ_KEYINFO, ..Default::default() })?;
        check_status(key, out.result)?;
        let info = KeyInfo {
            size: out.key_info.size,
            data_type: out.key_info.data_type,
            attributes: out.key_info.attributes,
        };
        self.cache.insert(key, info);
        Ok(info)
    }

    pub fn read_raw(&mut self, key: FourCC) -> Result<(KeyInfo, [u8; 32]), SmcError> {
        let info = self.key_info(key)?;
        let input = SmcParam {
            key,
            key_info: SmcKeyInfo { size: info.size, ..Default::default() },
            data8: CMD_READ_BYTES,
            ..Default::default()
        };
        let out = self.call(&input)?;
        check_status(key, out.result)?;
        Ok((info, out.bytes))
    }

    /// Reads any numeric key, whatever its type.
    pub fn read_number(&mut self, key: FourCC) -> Result<f64, SmcError> {
        let (info, bytes) = self.read_raw(key)?;
        let len = (info.size as usize).min(bytes.len());
        decode_number(info.data_type, &bytes[..len]).ok_or(SmcError::Type { key, found: info.data_type })
    }

    pub fn read_f32(&mut self, key: FourCC) -> Result<f32, SmcError> {
        let (info, bytes) = self.read_raw(key)?;
        if info.data_type != TYPE_FLT || info.size != 4 {
            return Err(SmcError::Type { key, found: info.data_type });
        }
        Ok(f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub fn read_u8(&mut self, key: FourCC) -> Result<u8, SmcError> {
        let (info, bytes) = self.read_raw(key)?;
        if info.size != 1 {
            return Err(SmcError::Type { key, found: info.data_type });
        }
        Ok(bytes[0])
    }

    fn write_raw(&mut self, key: FourCC, expected_type: Option<FourCC>, data: &[u8]) -> Result<(), SmcError> {
        let info = self.key_info(key)?;
        if info.size as usize != data.len() || expected_type.is_some_and(|t| t != info.data_type) {
            return Err(SmcError::Type { key, found: info.data_type });
        }
        let mut input = SmcParam {
            key,
            key_info: SmcKeyInfo { size: info.size, ..Default::default() },
            data8: CMD_WRITE_BYTES,
            ..Default::default()
        };
        input.bytes[..data.len()].copy_from_slice(data);
        let out = self.call(&input)?;
        check_status(key, out.result)
    }

    pub fn write_f32(&mut self, key: FourCC, value: f32) -> Result<(), SmcError> {
        self.write_raw(key, Some(TYPE_FLT), &value.to_le_bytes())
    }

    /// Writes a one-byte key (`ui8 `, `flag` or `hex_`).
    pub fn write_u8(&mut self, key: FourCC, value: u8) -> Result<(), SmcError> {
        self.write_raw(key, None, &[value])
    }

    pub fn key_count(&mut self) -> Result<u32, SmcError> {
        Ok(self.read_number(fourcc(b"#KEY"))? as u32)
    }

    pub fn key_at(&mut self, index: u32) -> Result<FourCC, SmcError> {
        let out = self.call(&SmcParam { data8: CMD_READ_INDEX, data32: index, ..Default::default() })?;
        if out.result != 0 {
            return Err(SmcError::Status(out.result));
        }
        Ok(out.key)
    }
}

impl Drop for Smc {
    fn drop(&mut self) {
        // SAFETY: `conn` came from IOServiceOpen and is closed exactly once.
        unsafe {
            IOServiceClose(self.conn);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn param_struct_is_80_bytes() {
        assert_eq!(std::mem::size_of::<SmcParam>(), 80);
    }

    #[test]
    fn fourcc_round_trip() {
        assert_eq!(fourcc(b"#KEY"), 0x234B_4559);
        assert_eq!(fourcc_to_string(fourcc(b"F0Ac")), "F0Ac");
        assert_eq!(fourcc_to_string(fourcc(b"flt ")), "flt ");
    }

    #[test]
    fn decodes_flt_little_endian() {
        let bytes = 2320.0f32.to_le_bytes();
        assert_eq!(decode_number(fourcc(b"flt "), &bytes), Some(2320.0));
    }

    #[test]
    fn decodes_big_endian_ints() {
        assert_eq!(decode_number(fourcc(b"ui8 "), &[7]), Some(7.0));
        assert_eq!(decode_number(fourcc(b"ui16"), &[0x96, 0x00]), Some(38400.0));
        assert_eq!(decode_number(fourcc(b"ui32"), &[0, 0, 0x0E, 0x1B]), Some(3611.0));
        assert_eq!(decode_number(fourcc(b"sp78"), &[0x1A, 0x80]), Some(26.5));
        assert_eq!(decode_number(fourcc(b"fpe2"), &[0x1F, 0x40]), Some(2000.0));
        assert_eq!(decode_number(fourcc(b"hex_"), &[1, 2]), None);
        assert_eq!(decode_number(fourcc(b"flt "), &[1, 2]), None);
    }

    #[test]
    #[ignore = "needs the Mac's SMC"]
    fn reads_fan_count_live() {
        let mut smc = Smc::open().expect("open AppleSMC");
        assert!(smc.read_u8(fourcc(b"FNum")).expect("read FNum") >= 1);
    }
}
