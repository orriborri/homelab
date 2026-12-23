//! Cognito USER_SRP_AUTH, ported from pycognito's `aws_srp.py` (checked against it in tests).
use base64::{engine::general_purpose::STANDARD, Engine};
use hmac::{Hmac, KeyInit, Mac};
use num_bigint::BigInt;
use sha2::{Digest, Sha256};

const N_HEX: &str = "FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74020BBEA63B139B22514A08798E3404DDEF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7EDEE386BFB5A899FA5AE9F24117C4B1FE649286651ECE45B3DC2007CB8A163BF0598DA48361C55D39A69163FA8FD24CF5F83655D23DCA3AD961C62F356208552BB9ED529077096966D670C354E4ABC9804F1746C08CA18217C32905E462E36CE3BE39E772C180E86039B2783A2EC07A28FB5C55DF06F4C52C9DE2BCBF6955817183995497CEA956AE515D2261898FA051015728E5A8AAAC42DAD33170D04507A33A85521ABDF1CBA64ECFB850458DBEF0A8AEA71575D060C7DB3970F85A6E1E4C7ABF5AE8CDB0933D71E8C94E04A25619DCEE3D2261AD2EE6BF12FFA06D98A0864D87602733EC86A64521F2B18177B200CBBE117577A615D6C770988C0BAD946E208E24FA074E5AB3143DB5BFCE0FD108E4B82D120A93AD2CAFFFFFFFFFFFFFFFF";

fn sha256(data: &[u8]) -> Vec<u8> {
    Sha256::digest(data).to_vec()
}

fn big(hex: &str) -> BigInt {
    BigInt::parse_bytes(hex.as_bytes(), 16).expect("hex")
}

fn n() -> BigInt {
    big(N_HEX)
}

/// Lowercase hex without leading zeros, as pycognito's `long_to_hex`.
fn to_hex(v: &BigInt) -> String {
    format!("{v:x}")
}

/// Pad to whole bytes, and add a zero byte when the top bit is set (pycognito `pad_hex`).
fn pad_hex(h: &str) -> String {
    if h.len() % 2 == 1 {
        format!("0{h}")
    } else if matches!(h.as_bytes()[0], b'8'..=b'9' | b'a'..=b'f' | b'A'..=b'F') {
        format!("00{h}")
    } else {
        h.to_string()
    }
}

fn unhex(h: &str) -> Vec<u8> {
    (0..h.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&h[i..i + 2], 16).expect("hex"))
        .collect()
}

fn hmac_sha256(key: &[u8], msg: &[u8]) -> Vec<u8> {
    let mut m = Hmac::<Sha256>::new_from_slice(key).expect("hmac key");
    m.update(msg);
    m.finalize().into_bytes().to_vec()
}

pub struct Srp {
    a: BigInt,
    pub big_a: BigInt,
}

impl Srp {
    pub fn new(random: &[u8; 128]) -> Self {
        let n = n();
        let a = BigInt::from_bytes_be(num_bigint::Sign::Plus, random) % &n;
        let big_a = BigInt::from(2).modpow(&a, &n);
        Srp { a, big_a }
    }

    pub fn srp_a_hex(&self) -> String {
        to_hex(&self.big_a)
    }

    /// 16-byte HKDF key for the PASSWORD_VERIFIER signature.
    pub fn password_key(
        &self,
        pool_suffix: &str,
        user_id: &str,
        password: &str,
        server_b_hex: &str,
        salt_hex: &str,
    ) -> Result<Vec<u8>, String> {
        let n = n();
        let g = BigInt::from(2);
        let b = big(server_b_hex);
        if (&b % &n) == BigInt::from(0) {
            return Err("srp_invalid_b".into());
        }
        let k = big(&hex_hash(&format!("00{N_HEX}02")));
        let u = big(&hex_hash(&(pad_hex(&to_hex(&self.big_a)) + &pad_hex(&to_hex(&b)))));
        if u == BigInt::from(0) {
            return Err("srp_invalid_u".into());
        }
        let up = sha256(format!("{pool_suffix}{user_id}:{password}").as_bytes());
        let mut xin = unhex(&pad_hex(salt_hex));
        xin.extend(up);
        let x = big(&hex_encode(sha256(&xin)));
        let gx = g.modpow(&x, &n);
        let base = (((&b - &k * gx) % &n) + &n) % &n;
        let s = base.modpow(&(&self.a + &u * &x), &n);
        let prk = hmac_sha256(&unhex(&pad_hex(&to_hex(&u))), &unhex(&pad_hex(&to_hex(&s))));
        let mut info = b"Caldera Derived Key".to_vec();
        info.push(1);
        Ok(hmac_sha256(&prk, &info)[..16].to_vec())
    }
}

fn hex_encode(b: Vec<u8>) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn hex_hash(hex: &str) -> String {
    hex_encode(sha256(&unhex(hex)))
}

/// Base64 HMAC signature over pool suffix, user id, secret block and timestamp.
pub fn claim_signature(
    key: &[u8],
    pool_suffix: &str,
    user_id: &str,
    secret_block_b64: &str,
    timestamp: &str,
) -> Result<String, String> {
    let block = STANDARD.decode(secret_block_b64).map_err(|_| "srp_bad_secret_block")?;
    let mut msg = pool_suffix.as_bytes().to_vec();
    msg.extend(user_id.as_bytes());
    msg.extend(block);
    msg.extend(timestamp.as_bytes());
    Ok(STANDARD.encode(hmac_sha256(key, &msg)))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Vectors from pycognito: AWSSRP with small_a fixed to the bytes below.
    #[test]
    fn matches_pycognito() {
        let srp = Srp::new(&[7u8; 128]);
        let key = srp.password_key("L8VWVNXl2", "user-id-1", "correct horse", "A1B2C3D4E5F60718293A4B5C6D7E8F901122334455667788", "00ab12cd34ef56").unwrap();
        assert_eq!(hex_encode(key), include_str!("../testdata/pycognito_key.hex").trim());
        assert_eq!(srp.srp_a_hex(), include_str!("../testdata/pycognito_a.hex").trim());
    }
}
