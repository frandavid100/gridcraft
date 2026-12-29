//! Password-protected documents.
//!
//! - AES-256-CBC, each file on its own, which LibreOffice wrote until 24.2: `craft-odf` reads it.
//! - Blowfish, each file on its own, the first ODF versions' and still Apache OpenOffice's.
//! - AES-256-GCM of the whole package in one file, `encrypted-package`, with a key made with
//!   Argon2id, which LibreOffice writes since.

use std::io::{Cursor, Read, Write};

use aes_gcm::aead::{Aead, KeyInit};
use blowfish::cipher::BlockCipherEncrypt;
use craft_odf::Encryption;
use craft_xml::El;
use sha1::Digest;

use crate::DecryptError;
use crate::package::{MAX_ENTRIES, MAX_PART, MAX_TOTAL};

/// The file that holds the whole document.
const PACKAGE: &str = "encrypted-package";
const MANIFEST: &str = craft_odf::MANIFEST_PATH;
const MAX_MANIFEST: u64 = 16 << 20;
/// Most a key may cost to make: a hostile file could ask for hours. LibreOffice's takes 3 passes
/// over 64 MB in 4 lanes, and 1,024 iterations in the files with Blowfish.
const MAX_PASSES: u32 = 32;
const MAX_MEMORY_KIB: u32 = 1 << 20;
const MAX_LANES: u32 = 32;
const MAX_ITERATIONS: u64 = 20_000_000;

/// Whether `bytes`, an ODF package, needs a password.
pub(crate) fn is_encrypted(bytes: &[u8]) -> bool {
    craft_odf::crypt::is_encrypted(bytes)
}

/// Whether a password could open the document, without one.
pub(crate) fn check(bytes: &[u8]) -> Result<(), DecryptError> {
    scheme(&manifest(bytes)?.1).map(|_| ())
}

/// The plain document inside one that `password` opens.
pub(crate) fn decrypt(bytes: &[u8], password: &str) -> Result<Vec<u8>, DecryptError> {
    let (xml, manifest) = manifest(bytes)?;
    match scheme(&manifest)? {
        Scheme::Files => {
            let limits = craft_odf::Limits { max_entry: MAX_PART, max_total: MAX_TOTAL, ..craft_odf::Limits::DEFAULT };
            craft_odf::crypt::decrypt_with(bytes, password, &limits).map_err(|e| match e {
                craft_odf::crypt::CryptError::WrongPassword => DecryptError::WrongPassword,
                craft_odf::crypt::CryptError::Unsupported(why) => DecryptError::Malformed(why),
            })
        }
        Scheme::Blowfish => blowfish(bytes, manifest, password),
        Scheme::Whole => whole(bytes, &xml, &manifest, password),
    }
}

enum Scheme {
    Files,
    Blowfish,
    Whole,
}

/// How the document is encrypted. An error names a way no one here can read.
fn scheme(m: &craft_odf::Manifest) -> Result<Scheme, DecryptError> {
    let unsupported = |name: &str| Err(DecryptError::Unsupported(name.rsplit(['#', ':']).next().unwrap_or(name).to_string()));
    let mut found = None;
    for (path, e) in m.entries.iter().filter_map(|f| Some((f.path.as_str(), f.encryption.as_ref()?))) {
        let pbkdf2 = e.derivation == "PBKDF2" || e.derivation.ends_with("#pbkdf2");
        found = Some(match e.algorithm.as_str() {
            a if a.ends_with("#aes256-gcm") && path == PACKAGE => {
                if !e.derivation.ends_with("argon2id") {
                    return unsupported(&e.derivation);
                }
                Scheme::Whole
            }
            _ if !pbkdf2 => return unsupported(&e.derivation),
            a if a.ends_with("#aes256-cbc") => Scheme::Files,
            a if a.to_ascii_lowercase().contains("blowfish") => Scheme::Blowfish,
            a => return unsupported(a),
        });
    }
    found.ok_or_else(|| damaged("no file says how it is encrypted"))
}

fn damaged(why: impl std::fmt::Display) -> DecryptError {
    DecryptError::Malformed(why.to_string())
}

type Zip<'a> = zip::ZipArchive<Cursor<&'a [u8]>>;

fn open(bytes: &[u8]) -> Result<Zip<'_>, DecryptError> {
    let zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(damaged)?;
    if zip.len() > MAX_ENTRIES { Err(damaged("it holds too many files")) } else { Ok(zip) }
}

fn entry(zip: &mut Zip<'_>, name: &str, limit: u64) -> Result<Vec<u8>, DecryptError> {
    let mut out = vec![];
    zip.by_name(name).map_err(damaged)?.take(limit + 1).read_to_end(&mut out).map_err(damaged)?;
    if out.len() as u64 > limit { Err(damaged(format!("{name} is too large"))) } else { Ok(out) }
}

fn manifest(bytes: &[u8]) -> Result<(Vec<u8>, craft_odf::Manifest), DecryptError> {
    let xml = entry(&mut open(bytes)?, MANIFEST, MAX_MANIFEST)?;
    let manifest = craft_odf::Manifest::parse(&xml);
    Ok((xml, manifest))
}

/// The password's digest, which the key is made from.
fn start_key(e: &Encryption, password: &str) -> Result<Vec<u8>, DecryptError> {
    match e.start_key.rsplit('#').next().unwrap_or_default().to_ascii_lowercase().as_str() {
        "sha256" => Ok(sha2::Sha256::digest(password.as_bytes()).to_vec()),
        // What files without a name for it have.
        "sha1" | "" => Ok(sha1::Sha1::digest(password.as_bytes()).to_vec()),
        other => Err(DecryptError::Unsupported(other.to_string())),
    }
}

/// Raw deflate data, inflated to at most `limit` bytes. `None` when it is damaged, which in what
/// was encrypted means another password.
fn inflate(data: &[u8], limit: u64) -> Option<Vec<u8>> {
    let mut out = vec![];
    flate2::read::DeflateDecoder::new(data).take(limit + 1).read_to_end(&mut out).ok()?;
    (out.len() as u64 <= limit).then_some(out)
}

fn whole(bytes: &[u8], xml: &[u8], manifest: &craft_odf::Manifest, password: &str) -> Result<Vec<u8>, DecryptError> {
    let e = manifest.entry(PACKAGE).and_then(|f| f.encryption.as_ref()).ok_or_else(|| damaged("no file says how it is encrypted"))?;
    // `craft-odf` does not read the costs. They have a prefix of LibreOffice's or the manifest's.
    let root = craft_xml::parse(xml).map_err(damaged)?;
    let cost = |name: &str, most: u32| {
        argon2_cost(&root, name).filter(|n| (1..=most).contains(n)).ok_or_else(|| damaged(format!("argon2-{name} is out of range")))
    };
    let (passes, memory, lanes) = (cost("iterations", MAX_PASSES)?, cost("memory", MAX_MEMORY_KIB)?, cost("lanes", MAX_LANES)?);
    let params = argon2::Params::new(memory, passes, lanes, Some(32)).map_err(damaged)?;
    let mut key = [0u8; 32];
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password_into(&start_key(e, password)?, &e.salt, &mut key)
        .map_err(damaged)?;
    let data = entry(&mut open(bytes)?, PACKAGE, MAX_PART)?;
    // The vector stands before the data too, as XML Encryption has it.
    let (iv, data) =
        data.split_first_chunk::<12>().filter(|(iv, _)| iv[..] == e.iv[..]).ok_or_else(|| damaged("its vector is not the one it says"))?;
    let plain = aes_gcm::Aes256Gcm::new(&key.into()).decrypt(&(*iv).into(), data).map_err(|_| DecryptError::WrongPassword)?;
    if plain.starts_with(b"PK") { Ok(plain) } else { inflate(&plain, MAX_PART).ok_or_else(|| damaged("the document inside is damaged")) }
}

fn argon2_cost(e: &El, name: &str) -> Option<u32> {
    let own = e.attrs.iter().find(|(k, _)| k.rsplit(':').next().and_then(|k| k.strip_prefix("argon2-")) == Some(name));
    own.and_then(|(_, v)| v.trim().parse().ok()).or_else(|| e.elements().find_map(|c| argon2_cost(c, name)))
}

/// PBKDF2 with HMAC-SHA-1, 16 bytes of it: one block.
fn pbkdf2(password: &[u8], salt: &[u8], iterations: u32) -> Result<[u8; 16], DecryptError> {
    use hmac::Mac;
    let mac = <hmac::Hmac<sha1::Sha1> as KeyInit>::new_from_slice(password).map_err(damaged)?;
    let sign = |data: &[&[u8]]| {
        let mut m = mac.clone();
        data.iter().for_each(|d| m.update(d));
        m.finalize().into_bytes()
    };
    let mut last = sign(&[salt, &1u32.to_be_bytes()]);
    let mut all = last;
    for _ in 1..iterations {
        last = sign(&[&last]);
        all.iter_mut().zip(&last).for_each(|(a, b)| *a ^= b);
    }
    all.first_chunk::<16>().copied().ok_or_else(|| damaged("no key"))
}

/// Blowfish in cipher feedback mode, by blocks of 8 bytes.
fn blowfish_cfb(key: &[u8], iv: &[u8], data: &mut [u8]) -> Result<(), DecryptError> {
    let cipher = <blowfish::Blowfish as KeyInit>::new_from_slice(key).map_err(damaged)?;
    let mut last: [u8; 8] = iv.try_into().map_err(|_| damaged("its vector is not of 8 bytes"))?;
    for block in data.chunks_mut(8) {
        let mut stream = last.into();
        cipher.encrypt_block(&mut stream);
        for ((d, s), l) in block.iter_mut().zip(stream.iter()).zip(last.iter_mut()) {
            *l = *d;
            *d ^= s;
        }
    }
    Ok(())
}

/// The package with its files decrypted, and a manifest that says so.
fn blowfish(bytes: &[u8], mut manifest: craft_odf::Manifest, password: &str) -> Result<Vec<u8>, DecryptError> {
    let mut zip = open(bytes)?;
    let mut out = zip::ZipWriter::new(Cursor::new(vec![]));
    let options = zip::write::SimpleFileOptions::default();
    let (mut work, mut total) = (0u64, 0u64);
    for f in &mut manifest.entries {
        let Some(e) = f.encryption.take() else { continue };
        let Ok(mut data) = entry(&mut zip, &f.path, MAX_PART) else { continue };
        work += u64::from(e.iterations);
        if e.iterations == 0 || work > MAX_ITERATIONS {
            return Err(damaged("its keys would take too long"));
        }
        blowfish_cfb(&pbkdf2(&start_key(&e, password)?, &e.salt, e.iterations)?, &e.iv, &mut data)?;
        let head = data.get(..data.len().min(1024)).unwrap_or_default();
        if !e.checksum.is_empty() && sha1::Sha1::digest(head)[..] != e.checksum[..] {
            return Err(DecryptError::WrongPassword);
        }
        let plain = inflate(&data, MAX_PART).ok_or(DecryptError::WrongPassword)?;
        total += plain.len() as u64;
        if total > MAX_TOTAL {
            return Err(damaged("it is too large"));
        }
        out.start_file(f.path.as_str(), options).and_then(|()| Ok(out.write_all(&plain)?)).map_err(damaged)?;
    }
    let kept: Vec<String> = zip.file_names().filter_map(|n| Some(n.ok()?.into_owned())).filter(|n| n != MANIFEST && !n.ends_with('/')).collect();
    for name in kept {
        // Those written above are refused a second time.
        if out.start_file(name.as_str(), options).is_err() {
            continue;
        }
        let data = entry(&mut zip, &name, MAX_PART)?;
        total += data.len() as u64;
        if total > MAX_TOTAL {
            return Err(damaged("it is too large"));
        }
        out.write_all(&data).map_err(damaged)?;
    }
    out.start_file(MANIFEST, options).and_then(|()| Ok(out.write_all(manifest.to_xml().as_bytes())?)).map_err(damaged)?;
    Ok(out.finish().map_err(damaged)?.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{make_zip, ods_tests::ods};
    use crate::{Format, check_encryption, sniff};

    const PASSWORD: &str = "clave ñ 1";

    fn opens(bytes: &[u8]) {
        assert_eq!(sniff(bytes), Format::Encrypted);
        assert_eq!(check_encryption(bytes), Ok(()));
        assert_eq!(crate::decrypt(bytes, "otra"), Err(DecryptError::WrongPassword));
        let plain = crate::decrypt(bytes, PASSWORD).unwrap();
        assert_eq!(sniff(&plain), Format::Ods);
        assert_eq!(crate::read_ods(&plain).unwrap().0.sheets[0].name, "Uno");
    }

    fn sample() -> Vec<u8> {
        ods(r#"<table:table table:name="Uno"/>"#)
    }

    fn deflated(data: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::DeflateEncoder::new(vec![], flate2::Compression::fast());
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    /// A manifest with one encrypted file. `rest` says how its key is made.
    fn manifest_of(file: &str, algorithm: &str, vector: &str, checksum: &str, rest: &str) -> String {
        format!(
            r#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" xmlns:loext="urn:org:documentfoundation:names:experimental:office:xmlns:loext:1.0"><manifest:file-entry manifest:full-path="{file}" manifest:media-type="text/xml"><manifest:encryption-data {checksum}><manifest:algorithm manifest:algorithm-name="{algorithm}" manifest:initialisation-vector="{vector}"/>{rest}</manifest:encryption-data></manifest:file-entry></manifest:manifest>"#
        )
    }

    #[test]
    fn each_file_with_aes() {
        opens(&craft_odf::crypt::encrypt(&sample(), PASSWORD).unwrap());
    }

    #[test]
    fn the_whole_package_with_aes_gcm() {
        let argon = |memory: u32| {
            format!(
                r#"<manifest:start-key-generation manifest:start-key-generation-name="http://www.w3.org/2001/04/xmlenc#sha256" manifest:key-size="32"/><manifest:key-derivation manifest:key-derivation-name="urn:org:documentfoundation:names:experimental:office:manifest:argon2id" loext:argon2-iterations="1" loext:argon2-memory="{memory}" loext:argon2-lanes="1" manifest:salt="MDEyMzQ1Njc4OWFiY2RlZg==" manifest:key-size="32"/>"#
            )
        };
        let mut key = [0u8; 32];
        argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, argon2::Params::new(64, 1, 1, Some(32)).unwrap())
            .hash_password_into(&sha2::Sha256::digest(PASSWORD.as_bytes()), b"0123456789abcdef", &mut key)
            .unwrap();
        let iv = *b"abcdefghijkl";
        let cipher = aes_gcm::Aes256Gcm::new(&key.into());
        for inside in [sample(), deflated(&sample())] {
            let data = [iv.to_vec(), cipher.encrypt(&iv.into(), inside.as_slice()).unwrap()].concat();
            let package = |memory| {
                let manifest = manifest_of(PACKAGE, "http://www.w3.org/2009/xmlenc11#aes256-gcm", "YWJjZGVmZ2hpamts", "", &argon(memory));
                make_zip(&[("mimetype", super::super::MIME), (MANIFEST, manifest.as_bytes()), (PACKAGE, &data)])
            };
            opens(&package(64));
            assert!(matches!(crate::decrypt(&package(u32::MAX), PASSWORD), Err(DecryptError::Malformed(_))), "a key that would take all the memory");
        }
    }

    #[test]
    fn each_file_with_blowfish() {
        let plain = sample();
        let content = entry(&mut open(&plain).unwrap(), "content.xml", MAX_PART).unwrap();
        let mut data = deflated(&content);
        let checksum = sha1::Sha1::digest(&data[..data.len().min(1024)]);
        let key = pbkdf2(&sha1::Sha1::digest(PASSWORD.as_bytes()), b"0123456789abcdef", 1024).unwrap();
        // The other way round: what feeds back is what comes out.
        let cipher = <blowfish::Blowfish as KeyInit>::new_from_slice(&key).unwrap();
        let mut last = *b"abcdefgh";
        for block in data.chunks_mut(8) {
            let mut stream = last.into();
            cipher.encrypt_block(&mut stream);
            block.iter_mut().zip(stream.iter()).for_each(|(d, s)| *d ^= s);
            last.iter_mut().zip(block.iter()).for_each(|(l, d)| *l = *d);
        }
        let checksum = format!(r#"manifest:checksum-type="SHA1/1K" manifest:checksum="{}""#, base64(&checksum));
        let key = r#"<manifest:key-derivation manifest:key-derivation-name="PBKDF2" manifest:iteration-count="1024" manifest:salt="MDEyMzQ1Njc4OWFiY2RlZg=="/>"#;
        let manifest = manifest_of("content.xml", "Blowfish CFB", "YWJjZGVmZ2g=", &checksum, key);
        opens(&make_zip(&[("mimetype", super::super::MIME), (MANIFEST, manifest.as_bytes()), ("content.xml", &data)]));
    }

    #[test]
    fn a_way_no_password_opens_is_named() {
        let key = r#"<manifest:key-derivation manifest:key-derivation-name="urn:x:pgp"/>"#;
        let manifest = manifest_of("content.xml", "http://www.w3.org/2001/04/xmlenc#aes256-cbc", "", "", key);
        let bytes = make_zip(&[("mimetype", super::super::MIME), (MANIFEST, manifest.as_bytes()), ("content.xml", b"x")]);
        assert_eq!(check_encryption(&bytes), Err(DecryptError::Unsupported("pgp".into())));
    }

    fn base64(data: &[u8]) -> String {
        const DIGITS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let digit = |chunk: &[u8], i: usize| {
            let bits = chunk.iter().chain([0, 0].iter()).take(3).fold(0u32, |n, b| n << 8 | u32::from(*b));
            if i > chunk.len() { '=' } else { char::from(DIGITS[(bits >> (18 - 6 * i) & 63) as usize]) }
        };
        data.chunks(3).flat_map(|c| (0..4).map(move |i| digit(c, i))).collect()
    }
}
