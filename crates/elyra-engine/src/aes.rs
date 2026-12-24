//! `AES_ENCRYPT()` and `AES_DECRYPT()`: MySQL's keys, modes and checks over the
//! RustCrypto implementations of AES, HKDF and PBKDF2.

use aes::cipher::block_padding::Pkcs7;
use aes::cipher::consts::U16;
use aes::cipher::{
    AsyncStreamCipher, BlockCipher, BlockDecrypt, BlockDecryptMut, BlockEncrypt, BlockEncryptMut,
    BlockSizeUser, KeyInit, KeyIvInit, StreamCipher,
};
use aes::{Aes128, Aes192, Aes256};
use elyra_core::{Error, Result, Value};
use sha2::Sha512;

use crate::{diag, strfn};

/// The values of `block_encryption_mode`, by MySQL's number for each.
pub(crate) const MODES: [&str; 18] = [
    "aes-128-ecb",
    "aes-192-ecb",
    "aes-256-ecb",
    "aes-128-cbc",
    "aes-192-cbc",
    "aes-256-cbc",
    "aes-128-cfb1",
    "aes-192-cfb1",
    "aes-256-cfb1",
    "aes-128-cfb8",
    "aes-192-cfb8",
    "aes-256-cfb8",
    "aes-128-cfb128",
    "aes-192-cfb128",
    "aes-256-cfb128",
    "aes-128-ofb",
    "aes-192-ofb",
    "aes-256-ofb",
];

const BLOCK: usize = 16;

/// One of [`MODES`].
#[derive(Clone, Copy)]
struct Mode(u8);

impl Mode {
    fn now() -> Self {
        Mode(diag::encryption_mode())
    }

    /// In bytes.
    fn key_length(self) -> usize {
        16 + 8 * usize::from(self.0 % 3)
    }

    fn chaining(self) -> u8 {
        self.0 / 3
    }

    fn has_vector(self) -> bool {
        self.chaining() > 0
    }

    /// ECB and CBC fill the last block; the others give as many bytes as they
    /// are given.
    fn pads(self) -> bool {
        self.chaining() < 2
    }
}

/// Whether this version has the mode MySQL gives the number `mode`. No crate
/// of the family has CFB with a feedback of one bit.
pub(crate) fn is_supported(mode: usize) -> bool {
    mode / 3 != 2
}

/// How many bytes `AES_ENCRYPT` makes of up to `length`.
pub(crate) fn encrypted_length(length: u64) -> u64 {
    match Mode::now().pads() {
        true => (length / BLOCK as u64 + 1) * BLOCK as u64,
        false => length,
    }
}

/// `AES_ENCRYPT(text, key [, iv [, kdf [, salt [, info | iterations]]]])`, and
/// `AES_DECRYPT` of the same. `name` is the function's, in lower case.
pub(crate) fn eval(name: &str, a: &[Value]) -> Result<Value> {
    let (Some(text), Some(password)) = (
        a.first().and_then(strfn::string),
        a.get(1).and_then(strfn::string),
    ) else {
        return Ok(Value::Null);
    };
    let mode = Mode::now();
    let vector = vector(name, a, mode)?;
    let key = match a.len() {
        ..=3 => folded(&password.bytes, mode.key_length()),
        _ => derived(&password.bytes, a, mode.key_length())?,
    };
    let made = match key.len() {
        16 => run::<Aes128>(name, mode, &key, &vector, &text.bytes),
        24 => run::<Aes192>(name, mode, &key, &vector, &text.bytes),
        _ => run::<Aes256>(name, mode, &key, &vector, &text.bytes),
    };
    Ok(made.map_or(Value::Null, Value::Bytes))
}

/// The initialization vector, the first block of the third argument. A mode
/// that has none ignores it, with a warning when it is the last argument.
fn vector(name: &str, a: &[Value], mode: Mode) -> Result<[u8; BLOCK]> {
    if !mode.has_vector() {
        if a.len() == 3 {
            diag::warning(1618, || "<IV> option ignored".into());
        }
        return Ok([0; BLOCK]);
    }
    let Some(given) = a.get(2) else {
        return Err(Error::ParamCount(name.into()));
    };
    strfn::string(given)
        .and_then(|given| given.bytes.get(..BLOCK)?.try_into().ok())
        .ok_or_else(|| {
            Error::Raised(
                1882,
                format!(
                    "The initialization vector supplied to {name} is too short. Must be at \
                     least {BLOCK} bytes long"
                ),
            )
        })
}

/// MySQL's key without a derivation: the password laid over itself, a key's
/// length at a time.
fn folded(password: &[u8], length: usize) -> Vec<u8> {
    let mut key = vec![0; length];
    for (at, byte) in password.iter().enumerate() {
        key[at % length] ^= byte;
    }
    key
}

/// The key the derivation of the arguments from the fourth on makes.
fn derived(password: &[u8], a: &[Value], length: usize) -> Result<Vec<u8>> {
    // An argument there is, shorter than `limit` bytes.
    let option = |at: usize, limit: usize| match a.get(at) {
        None => Ok(None),
        Some(value) => match strfn::string(value) {
            Some(text) if text.bytes.len() < limit => Ok(Some(text.bytes)),
            _ => Err(Error::Raised(
                3238,
                format!(
                    "KDF option size is invalid, please provide valid size < {limit} bytes and \
                     not NULL"
                ),
            )),
        },
    };
    let method = option(3, 256)?.unwrap_or_default();
    let mut key = vec![0; length];
    match method.as_ref() {
        b"hkdf" => {
            let salt = option(4, 256)?.unwrap_or_default();
            let info = option(5, 256)?.unwrap_or_default();
            hkdf::Hkdf::<Sha512>::new(Some(&salt), password)
                .expand(&info, &mut key)
                .map_err(|_| Error::Query("no key could be derived".into()))?;
        }
        b"pbkdf2_hmac" => {
            let salt = option(4, 256)?.unwrap_or_default();
            let iterations = match option(5, 6)? {
                Some(text) => leading_number(&text),
                None => 1000,
            };
            if !(1000..=65535).contains(&iterations) {
                return Err(Error::Raised(
                    3236,
                    "For KDF method pbkdf2_hmac iterations value less than 1000 or more than \
                     65535 is not allowed due to security reasons. Please provide iterations >= \
                     1000 and iterations < 65535"
                        .into(),
                ));
            }
            pbkdf2::pbkdf2_hmac::<Sha512>(password, &salt, iterations, &mut key);
        }
        _ => {
            return Err(Error::Raised(
                3235,
                "KDF method name is not valid. Please use hkdf or pbkdf2_hmac method name".into(),
            ))
        }
    }
    Ok(key)
}

/// The number text of a few characters starts with, or 0, as C's `atoi`.
fn leading_number(text: &[u8]) -> u32 {
    let text = text.trim_ascii_start();
    let text = text.strip_prefix(b"+").unwrap_or(text);
    text.iter()
        .take_while(|byte| byte.is_ascii_digit())
        .fold(0, |n, byte| n * 10 + u32::from(byte - b'0'))
}

/// `None` for bytes that are not a text encrypted with the key.
fn run<C>(name: &str, mode: Mode, key: &[u8], iv: &[u8], text: &[u8]) -> Option<Vec<u8>>
where
    C: BlockCipher
        + BlockSizeUser<BlockSize = U16>
        + BlockEncrypt
        + BlockDecrypt
        + BlockEncryptMut
        + BlockDecryptMut
        + KeyInit,
{
    let encrypts = name == "aes_encrypt";
    let mut stream = text.to_vec();
    match (mode.chaining(), encrypts) {
        (0, true) => {
            let cipher = C::new_from_slice(key).ok()?;
            return Some(cipher.encrypt_padded_vec::<Pkcs7>(text));
        }
        (0, false) => {
            let cipher = C::new_from_slice(key).ok()?;
            return cipher.decrypt_padded_vec::<Pkcs7>(text).ok();
        }
        (1, true) => {
            let cipher = cbc::Encryptor::<C>::new_from_slices(key, iv).ok()?;
            return Some(cipher.encrypt_padded_vec_mut::<Pkcs7>(text));
        }
        (1, false) => {
            let cipher = cbc::Decryptor::<C>::new_from_slices(key, iv).ok()?;
            return cipher.decrypt_padded_vec_mut::<Pkcs7>(text).ok();
        }
        (3, true) => cfb8::Encryptor::<C>::new_from_slices(key, iv)
            .ok()?
            .encrypt(&mut stream),
        (3, false) => cfb8::Decryptor::<C>::new_from_slices(key, iv)
            .ok()?
            .decrypt(&mut stream),
        (4, true) => cfb_mode::Encryptor::<C>::new_from_slices(key, iv)
            .ok()?
            .encrypt(&mut stream),
        (4, false) => cfb_mode::Decryptor::<C>::new_from_slices(key, iv)
            .ok()?
            .decrypt(&mut stream),
        (5, _) => ofb::Ofb::<C>::new_from_slices(key, iv)
            .ok()?
            .apply_keystream(&mut stream),
        _ => return None,
    }
    Some(stream)
}
