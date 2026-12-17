//! Cryptographic helpers used by the keyring and browser integration. The
//! primitives are provided by libsodium through [`sodium`].

pub mod sodium;

use rand::Rng;

/// Generates a random alphanumeric password with punctuation. Used for
/// internal tokens, not for the user-facing generator.
pub fn generate_password(len: usize) -> String {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789!@#$%^&*()-_=+";
    let mut rng = rand::thread_rng();
    (0..len).map(|_| CHARS[rng.gen_range(0..CHARS.len())] as char).collect()
}
