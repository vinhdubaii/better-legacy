//! Tokens on disk, encrypted for the current Windows user, and the client token
//! of this installation.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::error::{Error, Result};
use crate::files::{hex, write_atomic};

/// Encrypts what is saved. Tests replace it with a fake.
pub trait Protector {
    fn protect(&self, plain: &[u8]) -> io::Result<Vec<u8>>;
    fn unprotect(&self, sealed: &[u8]) -> io::Result<Vec<u8>>;
}

/// The Windows data protection API. Elsewhere nothing can be saved, rather
/// than saving it readable.
pub struct Dpapi;

#[cfg(windows)]
impl Protector for Dpapi {
    fn protect(&self, plain: &[u8]) -> io::Result<Vec<u8>> {
        dpapi::run(plain, true)
    }

    fn unprotect(&self, sealed: &[u8]) -> io::Result<Vec<u8>> {
        dpapi::run(sealed, false)
    }
}

#[cfg(not(windows))]
impl Protector for Dpapi {
    fn protect(&self, _: &[u8]) -> io::Result<Vec<u8>> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn unprotect(&self, _: &[u8]) -> io::Result<Vec<u8>> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(windows)]
mod dpapi {
    use std::{io, ptr, slice};

    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };
    use zeroize::Zeroize;

    pub fn run(input: &[u8], protect: bool) -> io::Result<Vec<u8>> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(input.len()).map_err(io::Error::other)?,
            // Windows only reads it.
            pbData: input.as_ptr().cast_mut(),
        };
        let mut output = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };
        let flags = CRYPTPROTECT_UI_FORBIDDEN;
        // SAFETY: `input` points to `cbData` readable bytes for the whole call,
        // `output` is writable and every optional argument is null.
        let done = unsafe {
            if protect {
                CryptProtectData(
                    &input,
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    flags,
                    &mut output,
                )
            } else {
                CryptUnprotectData(
                    &input,
                    ptr::null_mut(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    flags,
                    &mut output,
                )
            }
        };
        if done == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: on success `output` holds `cbData` bytes allocated by
        // Windows, which are copied, wiped and freed exactly once.
        unsafe {
            let bytes = slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
            let result = bytes.to_vec();
            bytes.zeroize();
            LocalFree(output.pbData.cast());
            Ok(result)
        }
    }
}

/// It has no `Debug`, so a token cannot be printed by accident.
#[derive(Serialize, Deserialize)]
pub(super) struct Tokens {
    pub access_token: String,
    /// The client token the access token was issued for.
    pub client_token: String,
}

impl Drop for Tokens {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.access_token);
    }
}

pub(super) struct Store<P> {
    dir: PathBuf,
    protector: P,
}

impl<P: Protector> Store<P> {
    pub fn new(data_dir: &Path, protector: P) -> Self {
        Self {
            dir: data_dir.join("ely"),
            protector,
        }
    }

    /// A random value made once per installation.
    pub fn client_token(&self) -> Result<String> {
        let path = self.dir.join("client-token");
        if let Ok(token) = fs::read_to_string(&path)
            && token.len() == 32
            && token.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Ok(token);
        }
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|error| io_error(&path, io::Error::other(error)))?;
        let token = hex(&bytes);
        write_atomic(&path, token.as_bytes()).map_err(|error| io_error(&path, error))?;
        Ok(token)
    }

    pub fn save(&self, uuid: &str, tokens: &Tokens) -> Result<()> {
        let path = self.path(uuid);
        let mut plain = Zeroizing::new(Vec::with_capacity(8192));
        serde_json::to_writer(&mut *plain, tokens)
            .map_err(|error| io_error(&path, error.into()))?;
        let sealed = self.protector.protect(&plain);
        let sealed = sealed.map_err(|error| io_error(&path, error))?;
        write_atomic(&path, &sealed).map_err(|error| io_error(&path, error))
    }

    /// `None` means signing in again: there is no token, or it cannot be
    /// decrypted or read as one.
    pub fn load(&self, uuid: &str) -> Result<Option<Tokens>> {
        let path = self.path(uuid);
        let sealed = match fs::read(&path) {
            Ok(sealed) => sealed,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error(&path, error)),
        };
        let Ok(plain) = self.protector.unprotect(&sealed) else {
            return Ok(None);
        };
        let plain = Zeroizing::new(plain);
        Ok(serde_json::from_slice(&plain).ok())
    }

    pub fn delete(&self, uuid: &str) -> Result<()> {
        let path = self.path(uuid);
        match fs::remove_file(&path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(io_error(&path, error)),
            _ => Ok(()),
        }
    }

    fn path(&self, uuid: &str) -> PathBuf {
        // The settings file can be edited by hand, so this is checked again.
        let safe: String = uuid.chars().filter(char::is_ascii_hexdigit).collect();
        self.dir.join(format!("{safe}.token"))
    }
}

fn io_error(path: &Path, source: io::Error) -> Error {
    Error::Io {
        path: path.to_owned(),
        source,
    }
}
