//! Password-encrypted workbooks. Excel wraps the ordinary OOXML package in a compound file with
//! two streams, `EncryptionInfo` and `EncryptedPackage`. `craft-offcrypto` reads them (Agile and
//! Standard encryption; RC4, Extensible, certificate-only and rights-managed files are named as
//! unsupported) and writes Agile encryption as Excel does; this module keeps GridCraft's error type.

/// Why an encrypted workbook couldn't be decrypted.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DecryptError {
    #[error("the password is incorrect")]
    WrongPassword,
    /// The scheme, e.g. "RC4" or "Extensible", to complete "uses {0} encryption".
    #[error("{0} encryption isn't supported")]
    Unsupported(String),
    #[error("the encrypted file is damaged ({0})")]
    Malformed(String),
}

impl From<craft_offcrypto::Error> for DecryptError {
    fn from(e: craft_offcrypto::Error) -> Self {
        use craft_offcrypto::Error as E;
        match e {
            E::WrongPassword | E::PasswordRequired => DecryptError::WrongPassword,
            E::Unsupported(scheme) => DecryptError::Unsupported(scheme),
            E::Malformed(detail) | E::TooLarge(detail) => DecryptError::Malformed(detail),
            e => DecryptError::Malformed(e.to_string()),
        }
    }
}

/// The plain package (a zip) inside an encrypted workbook, `.xlsx` or `.ods`.
pub fn decrypt(bytes: &[u8], password: &str) -> Result<Vec<u8>, DecryptError> {
    if is_zip(bytes) {
        return crate::ods::crypt::decrypt(bytes, password);
    }
    craft_offcrypto::decrypt(bytes, Some(password)).map_err(DecryptError::from)
}

/// Wraps a plain OOXML package in an encrypted workbook that `password` opens: Agile encryption
/// with AES-256 and SHA-512, as Excel's Encrypt with Password writes it.
pub fn encrypt(package: &[u8], password: &str) -> Result<Vec<u8>, EncryptError> {
    craft_offcrypto::encrypt(package, password).map_err(EncryptError::from)
}

/// Refuses a password an encrypted workbook can't have.
pub fn check_password(password: &str) -> Result<(), EncryptError> {
    craft_offcrypto::check_password(password).map_err(EncryptError::from)
}

/// Why a workbook couldn't be encrypted.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum EncryptError {
    #[error("{0}")]
    Password(String),
    #[error("the workbook couldn't be encrypted ({0})")]
    Failed(String),
}

impl From<craft_offcrypto::Error> for EncryptError {
    fn from(e: craft_offcrypto::Error) -> Self {
        match e {
            craft_offcrypto::Error::BadPassword(why) => EncryptError::Password(why),
            e => EncryptError::Failed(e.to_string()),
        }
    }
}

/// Whether the right password could decrypt this encrypted workbook, checked without one. An
/// error names a scheme no password opens (RC4, rights management…) or damage, so callers can
/// say so instead of asking for a password first.
pub fn check_encryption(bytes: &[u8]) -> Result<(), DecryptError> {
    if is_zip(bytes) {
        return crate::ods::crypt::check(bytes);
    }
    craft_offcrypto::check(bytes).map_err(DecryptError::from)
}

/// Whether a compound file holds an encryption stream, at any depth. A damaged directory falls
/// back to a search for the stream names, so the file is still reported as encrypted.
pub(crate) fn is_encrypted(bytes: &[u8]) -> bool {
    ["EncryptedPackage", "EncryptionInfo"].iter().any(|n| craft_cfb::has_entry_named(bytes, n, &craft_cfb::Limits::default()))
}

/// An encrypted OpenDocument file is a zip with encrypted files; the others are compound files.
fn is_zip(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK")
}
