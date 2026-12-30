use std::ffi::CStr;
use std::io;

use esp_idf_svc::handle::RawHandle;
use esp_idf_svc::nvs::{EspDefaultNvs, EspDefaultNvsPartition};
use esp_idf_svc::sys::{self, EspError};
use keel_saver::Store;

/// The name in the partition that the text is under. Wi-Fi keeps its own things there too.
const NAMESPACE: &str = "keel";
const KEY: &str = "params";
/// The same, as C wants it.
const C_KEY: &CStr = c"params";

/// Keeps the text in the `nvs` partition, which ESP-IDF makes for settings: it spreads the writes, so
/// the flash doesn't wear out in one place.
///
/// All of it is one value, because a name there can only have 15 characters, too few for most params.
pub struct Flash {
    pub partition: EspDefaultNvsPartition,
}

impl Flash {
    fn open(&self) -> Result<EspDefaultNvs, EspError> {
        EspDefaultNvs::new(self.partition.clone(), NAMESPACE, true)
    }

    fn read(&self) -> Result<Vec<u8>, EspError> {
        let nvs = self.open()?;
        let mut bytes = vec![0; nvs.blob_len(KEY)?.unwrap_or(0)];
        if !bytes.is_empty() {
            nvs.get_blob(KEY, &mut bytes)?;
        }
        Ok(bytes)
    }

    fn write(&self, bytes: &[u8]) -> Result<(), EspError> {
        let nvs = self.open()?;
        if bytes.is_empty() {
            return nvs.remove(KEY).map(|_| ());
        }
        // Not `nvs.set_blob`: that erases the old value first, so a power loss could leave neither.
        // SAFETY: the handle is open, the key ends with a 0, and it reads exactly `bytes`.
        unsafe {
            let (data, length) = (bytes.as_ptr().cast(), bytes.len());
            sys::esp!(sys::nvs_set_blob(nvs.handle(), C_KEY.as_ptr(), data, length))?;
            sys::esp!(sys::nvs_commit(nvs.handle()))
        }
    }
}

impl Store for Flash {
    fn load(&self) -> io::Result<String> {
        let bytes = self.read().map_err(io::Error::other)?;
        String::from_utf8(bytes).map_err(io::Error::other)
    }

    fn save(&self, text: &str) -> io::Result<()> {
        self.write(text.as_bytes()).map_err(io::Error::other)
    }
}
