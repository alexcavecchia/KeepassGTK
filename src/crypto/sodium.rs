//! Minimal bindings to the system libsodium for the browser protocol.
//!
//! KeePassXC-Browser encrypts every message with the TweetNaCl `box` primitive
//! (X25519 + XSalsa20-Poly1305). Rather than pulling a large Rust crypto stack
//! into the build, we use the small, well audited libsodium that is already a
//! dependency of the stock KeePassXC package.
//!
//! The functions are deliberately tiny and fallible: a missing or broken
//! libsodium only disables browser integration, never the password manager.

use std::ffi::{c_char, c_int, c_void, CString};
use std::sync::OnceLock;

pub const PUBLIC_KEY_BYTES: usize = 32;
pub const SECRET_KEY_BYTES: usize = 32;
pub const NONCE_BYTES: usize = 24;
pub const MAC_BYTES: usize = 16;

// libsodium is loaded at runtime instead of being linked at build time. Its
// SONAME changes between releases (`libsodium.so.23` on Debian, `.so.26` on
// Fedora and Arch), and a hard link would also make the whole application fail
// to start on systems without it. Loading dynamically keeps the promise in the
// module docs: no libsodium means no browser integration, nothing else.
#[link(name = "dl")]
unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

/// `RTLD_NOW` from `<dlfcn.h>`.
const RTLD_NOW: c_int = 2;

type SodiumInit = unsafe extern "C" fn() -> c_int;
type CryptoBoxKeypair = unsafe extern "C" fn(*mut u8, *mut u8) -> c_int;
type CryptoBoxEasy =
    unsafe extern "C" fn(*mut u8, *const u8, u64, *const u8, *const u8, *const u8) -> c_int;
type CryptoBoxOpenEasy =
    unsafe extern "C" fn(*mut u8, *const u8, u64, *const u8, *const u8, *const u8) -> c_int;
type RandombytesBuf = unsafe extern "C" fn(*mut u8, usize);

/// Resolved entry points of the loaded library.
struct Sodium {
    init: SodiumInit,
    keypair: CryptoBoxKeypair,
    seal: CryptoBoxEasy,
    open: CryptoBoxOpenEasy,
    random: RandombytesBuf,
}

/// SONAMEs to try, newest first. `libsodium.so` covers development installs.
const CANDIDATES: [&str; 4] = [
    "libsodium.so.26",
    "libsodium.so.23",
    "libsodium.so",
    "libsodium.so.18",
];

fn open_library() -> Option<*mut c_void> {
    CANDIDATES.iter().find_map(|name| {
        let name = CString::new(*name).ok()?;
        // SAFETY: `name` is NUL terminated; a null handle is checked below.
        let handle = unsafe { dlopen(name.as_ptr(), RTLD_NOW) };
        (!handle.is_null()).then_some(handle)
    })
}

/// Resolves one symbol, returning `None` when the library lacks it.
///
/// # Safety
///
/// `handle` must come from a successful `dlopen`.
unsafe fn symbol(handle: *mut c_void, name: &str) -> Option<*mut c_void> {
    let name = CString::new(name).ok()?;
    let address = unsafe { dlsym(handle, name.as_ptr()) };
    (!address.is_null()).then_some(address)
}

fn load() -> Option<Sodium> {
    let handle = open_library()?;
    // SAFETY: every address is resolved from the libsodium handle and is cast
    // to the prototype documented in `<sodium.h>`; a mismatch would be an ABI
    // break, which the SONAME list above exists to avoid.
    unsafe {
        Some(Sodium {
            init: std::mem::transmute::<*mut c_void, SodiumInit>(symbol(handle, "sodium_init")?),
            keypair: std::mem::transmute::<*mut c_void, CryptoBoxKeypair>(symbol(
                handle,
                "crypto_box_keypair",
            )?),
            seal: std::mem::transmute::<*mut c_void, CryptoBoxEasy>(symbol(
                handle,
                "crypto_box_easy",
            )?),
            open: std::mem::transmute::<*mut c_void, CryptoBoxOpenEasy>(symbol(
                handle,
                "crypto_box_open_easy",
            )?),
            random: std::mem::transmute::<*mut c_void, RandombytesBuf>(symbol(
                handle,
                "randombytes_buf",
            )?),
        })
    }
}

/// The loaded library, after a successful `sodium_init`. Resolution happens
/// once per process; the handle is intentionally never closed.
fn sodium() -> Option<&'static Sodium> {
    static SODIUM: OnceLock<Option<Sodium>> = OnceLock::new();
    SODIUM
        .get_or_init(|| {
            let library = load()?;
            // SAFETY: `sodium_init` only initializes internal state and is safe
            // to call more than once.
            (unsafe { (library.init)() } >= 0).then_some(library)
        })
        .as_ref()
}

/// A NaCl `box` key pair.
#[derive(Clone)]
pub struct KeyPair {
    pub public: [u8; PUBLIC_KEY_BYTES],
    pub secret: [u8; SECRET_KEY_BYTES],
}

/// True when libsodium could be loaded and initialized.
pub fn available() -> bool {
    sodium().is_some()
}

/// Generate a fresh random key pair.
pub fn keypair() -> Option<KeyPair> {
    let library = sodium()?;
    let mut public = [0u8; PUBLIC_KEY_BYTES];
    let mut secret = [0u8; SECRET_KEY_BYTES];
    // SAFETY: both buffers have exactly the documented sizes.
    if unsafe { (library.keypair)(public.as_mut_ptr(), secret.as_mut_ptr()) } != 0 {
        return None;
    }
    Some(KeyPair { public, secret })
}

/// Fill a buffer with cryptographically secure random bytes.
pub fn random_bytes(len: usize) -> Option<Vec<u8>> {
    let library = sodium()?;
    let mut buffer = vec![0u8; len];
    // SAFETY: the pointer and length describe the allocated buffer.
    unsafe { (library.random)(buffer.as_mut_ptr(), len) };
    Some(buffer)
}

/// Encrypt `message` with the NaCl `box` construction.
pub fn seal(
    message: &[u8],
    nonce: &[u8; NONCE_BYTES],
    recipient_public_key: &[u8; PUBLIC_KEY_BYTES],
    sender_secret_key: &[u8; SECRET_KEY_BYTES],
) -> Option<Vec<u8>> {
    let library = sodium()?;
    let mut ciphertext = vec![0u8; message.len() + MAC_BYTES];
    // SAFETY: all pointers reference buffers of the documented lengths.
    let result = unsafe {
        (library.seal)(
            ciphertext.as_mut_ptr(),
            message.as_ptr(),
            message.len() as u64,
            nonce.as_ptr(),
            recipient_public_key.as_ptr(),
            sender_secret_key.as_ptr(),
        )
    };
    (result == 0).then_some(ciphertext)
}

/// Decrypt a NaCl `box` message. Returns `None` on any authentication error.
pub fn open(
    ciphertext: &[u8],
    nonce: &[u8; NONCE_BYTES],
    sender_public_key: &[u8; PUBLIC_KEY_BYTES],
    recipient_secret_key: &[u8; SECRET_KEY_BYTES],
) -> Option<Vec<u8>> {
    let library = sodium()?;
    if ciphertext.len() < MAC_BYTES {
        return None;
    }
    let mut message = vec![0u8; ciphertext.len() - MAC_BYTES];
    // SAFETY: all pointers reference buffers of the documented lengths.
    let result = unsafe {
        (library.open)(
            message.as_mut_ptr(),
            ciphertext.as_ptr(),
            ciphertext.len() as u64,
            nonce.as_ptr(),
            sender_public_key.as_ptr(),
            recipient_secret_key.as_ptr(),
        )
    };
    (result == 0).then_some(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn box_round_trip() {
        if !available() {
            return;
        }
        let alice = keypair().expect("alice key pair");
        let bob = keypair().expect("bob key pair");
        let nonce = [7u8; NONCE_BYTES];
        let message = b"keepassgtk browser protocol";

        let ciphertext = seal(message, &nonce, &bob.public, &alice.secret).expect("seal");
        assert_ne!(ciphertext.as_slice(), message);

        // Bob opens with Alice's public key.
        let plain = open(&ciphertext, &nonce, &alice.public, &bob.secret).expect("open");
        assert_eq!(plain, message);

        // A message sealed for Bob cannot be opened by a third party.
        let carol = keypair().expect("carol key pair");
        assert!(open(&ciphertext, &nonce, &alice.public, &carol.secret).is_none());

        // A different nonce must fail authentication as well.
        let wrong_nonce = [8u8; NONCE_BYTES];
        assert!(open(&ciphertext, &wrong_nonce, &alice.public, &bob.secret).is_none());
    }

    #[test]
    fn random_bytes_are_not_constant() {
        if !available() {
            return;
        }
        let a = random_bytes(24).unwrap();
        let b = random_bytes(24).unwrap();
        assert_eq!(a.len(), 24);
        assert_ne!(a, b);
    }
}
