//! DPoP (RFC 9449) with ES256, the proof every freecode request carries.
//!
//! The keypair lives inside the account credential, so a token refresh keeps the
//! same public key (freecode binds the access token to it). Proofs are built by
//! hand because the JWK must travel in the protected header, which `jsonwebtoken`
//! and friends do not expose.

use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ob_core::{ChatError, Kind};
use p256::ecdsa::{Signature, SigningKey, signature::Signer};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::random;

const DPOP_TYP: &str = "dpop+jwt";
const DPOP_ALG: &str = "ES256";

/// An EC P-256 key in JWK form. `d` is present only on the private key.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Jwk {
    pub kty: String,
    pub crv: String,
    pub x: String,
    pub y: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub d: String,
}

impl Jwk {
    pub fn public_json(&self) -> Value {
        json!({ "kty": self.kty, "crv": self.crv, "x": self.x, "y": self.y })
    }

    fn public(&self) -> Self {
        Self {
            kty: self.kty.clone(),
            crv: self.crv.clone(),
            x: self.x.clone(),
            y: self.y.clone(),
            d: String::new(),
        }
    }
}

/// Creates a fresh P-256 keypair. `d` is drawn from the OS RNG and retried on the
/// (astronomically unlikely) off-curve scalar instead of trusting the first draw.
pub fn generate_key() -> Result<(String, String), ChatError> {
    for _ in 0..8 {
        let mut bytes = [0u8; 32];
        rand::fill(&mut bytes);
        let Ok(key) = SigningKey::from_slice(&bytes) else {
            continue;
        };
        let point = key.verifying_key().to_sec1_point(false);
        let point = point.as_ref();
        // SEC1 uncompressed point: 0x04 || X (32) || Y (32).
        if point.len() != 65 || point[0] != 0x04 {
            continue;
        }
        let private = Jwk {
            kty: "EC".into(),
            crv: "P-256".into(),
            x: URL_SAFE_NO_PAD.encode(&point[1..33]),
            y: URL_SAFE_NO_PAD.encode(&point[33..65]),
            d: URL_SAFE_NO_PAD.encode(bytes),
        };
        let private_json = serde_json::to_string(&private).map_err(encode_error)?;
        let public_json = serde_json::to_string(&private.public()).map_err(encode_error)?;
        return Ok((private_json, public_json));
    }
    Err(ChatError::new(
        Kind::Upstream,
        "could not generate a usable DPoP key",
    ))
}

/// Builds one DPoP proof. `htu` is the request URL without its query string, as
/// the server binds the proof to it.
pub fn proof(
    private_jwk: &str,
    method: &str,
    target: &str,
    access_token: Option<&str>,
    nonce: Option<&str>,
) -> Result<String, ChatError> {
    let jwk: Jwk = serde_json::from_str(private_jwk)
        .map_err(|_| ChatError::new(Kind::Auth, "stored DPoP key is not readable"))?;
    if jwk.kty != "EC" || jwk.crv != "P-256" {
        return Err(ChatError::new(
            Kind::Auth,
            "stored DPoP key must be an EC P-256 key",
        ));
    }
    if jwk.d.is_empty() || jwk.x.is_empty() || jwk.y.is_empty() {
        return Err(ChatError::new(
            Kind::Auth,
            "stored DPoP key is missing key material",
        ));
    }
    let key = signing_key(&jwk)?;
    let htu = htu_of(target)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();

    let header = json!({
        "typ": DPOP_TYP,
        "alg": DPOP_ALG,
        "jwk": jwk.public_json(),
    });
    let mut claims = json!({
        "htm": method.to_ascii_uppercase(),
        "htu": htu,
        "iat": now,
        "jti": random::hex(16),
    });
    if let Some(token) = access_token.filter(|t| !t.is_empty()) {
        claims["ath"] = Value::String(URL_SAFE_NO_PAD.encode(Sha256::digest(token.as_bytes())));
    }
    if let Some(nonce) = nonce.filter(|n| !n.is_empty()) {
        claims["nonce"] = Value::String(nonce.to_string());
    }
    let signing_input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header.to_string()),
        URL_SAFE_NO_PAD.encode(claims.to_string())
    );
    let signature: Signature = key.sign(signing_input.as_bytes());
    // JWS wants the raw r||s pair; `to_bytes` is exactly that (64 bytes).
    Ok(format!(
        "{signing_input}.{}",
        URL_SAFE_NO_PAD.encode(signature.to_bytes())
    ))
}

/// `scheme://host[:port]/path`, the form the server compares the proof's `htu` against.
pub fn htu_of(target: &str) -> Result<String, ChatError> {
    let parsed = reqwest::Url::parse(target)
        .map_err(|_| ChatError::new(Kind::Upstream, "invalid DPoP request URL"))?;
    let Some(host) = parsed.host_str() else {
        return Err(ChatError::new(Kind::Upstream, "invalid DPoP request URL"));
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ChatError::new(
            Kind::Upstream,
            "invalid DPoP target: credentials in URL",
        ));
    }
    match parsed.port() {
        Some(port) => Ok(format!(
            "{}://{host}:{port}{}",
            parsed.scheme(),
            parsed.path()
        )),
        None => Ok(format!("{}://{host}{}", parsed.scheme(), parsed.path())),
    }
}

fn signing_key(jwk: &Jwk) -> Result<SigningKey, ChatError> {
    let x = URL_SAFE_NO_PAD
        .decode(jwk.x.as_bytes())
        .map_err(|_| ChatError::new(Kind::Auth, "stored DPoP key is not readable"))?;
    let y = URL_SAFE_NO_PAD
        .decode(jwk.y.as_bytes())
        .map_err(|_| ChatError::new(Kind::Auth, "stored DPoP key is not readable"))?;
    if x.is_empty() || y.is_empty() {
        return Err(ChatError::new(
            Kind::Auth,
            "stored DPoP key is missing public coordinates",
        ));
    }
    let d = URL_SAFE_NO_PAD
        .decode(jwk.d.as_bytes())
        .map_err(|_| ChatError::new(Kind::Auth, "stored DPoP key is not readable"))?;
    SigningKey::from_slice(&d)
        .map_err(|_| ChatError::new(Kind::Auth, "stored DPoP key is not a valid P-256 key"))
}

fn encode_error(error: serde_json::Error) -> ChatError {
    ChatError::new(Kind::Upstream, format!("encode DPoP key: {error}"))
}

/// Remembers the `dpop-nonce` an origin handed out so the next proof can echo it.
/// Nonces are only ever learned from a response, never guessed.
#[derive(Debug, Default)]
pub struct NonceCache {
    origin: Mutex<HashMap<String, String>>,
    create_at: Mutex<HashMap<String, SystemTime>>,
}

/// Nonces are rotated by the server; reusing a stale one just costs a retry, so
/// the cache is bounded by age rather than size.
const NONCE_MAX_AGE: Duration = Duration::from_secs(3600);

impl NonceCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, url: &str) -> Option<String> {
        let origin = origin_of(url);
        let created = *lock(&self.create_at).get(&origin)?;
        if created.elapsed().unwrap_or_default() > NONCE_MAX_AGE {
            return None;
        }
        lock(&self.origin).get(&origin).cloned()
    }

    pub fn set(&self, url: &str, nonce: &str) {
        if nonce.is_empty() {
            return;
        }
        let origin = origin_of(url);
        lock(&self.origin).insert(origin.clone(), nonce.to_string());
        lock(&self.create_at).insert(origin, SystemTime::now());
    }
}

fn origin_of(url: &str) -> String {
    match reqwest::Url::parse(url) {
        Ok(parsed) => {
            let host = parsed.host_str().unwrap_or_default();
            match parsed.port() {
                Some(port) => format!("{}://{host}:{port}", parsed.scheme()),
                None => format!("{}://{host}", parsed.scheme()),
            }
        }
        Err(_) => url.to_string(),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use p256::ecdsa::{VerifyingKey, signature::Verifier};

    fn decode(part: &str) -> Value {
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(part).unwrap()).unwrap()
    }

    #[test]
    fn keypair_is_a_valid_public_and_private_jwk() {
        let (private, public) = generate_key().unwrap();
        let private: Jwk = serde_json::from_str(&private).unwrap();
        let public: Jwk = serde_json::from_str(&public).unwrap();
        assert_eq!(private.kty, "EC");
        assert_eq!(private.crv, "P-256");
        assert_eq!(private.x, public.x);
        assert_eq!(private.y, public.y);
        assert!(!private.d.is_empty());
        assert!(public.d.is_empty());
        assert_eq!(URL_SAFE_NO_PAD.decode(&private.d).unwrap().len(), 32);
    }

    #[test]
    fn proof_carries_the_jwk_and_a_verifiable_es256_signature() {
        let (private, _) = generate_key().unwrap();
        let token = "access-token";
        let proof = proof(
            &private,
            "post",
            "https://api.freecode.sh/x?q=1",
            Some(token),
            None,
        )
        .unwrap();
        let parts: Vec<&str> = proof.split('.').collect();
        assert_eq!(parts.len(), 3);
        let header = decode(parts[0]);
        assert_eq!(header["typ"], "dpop+jwt");
        assert_eq!(header["alg"], "ES256");
        let jwk = &header["jwk"];
        assert_eq!(jwk["kty"], "EC");
        assert_eq!(jwk["crv"], "P-256");
        assert!(jwk.get("d").is_none());

        let claims = decode(parts[1]);
        assert_eq!(claims["htm"], "POST");
        assert_eq!(claims["htu"], "https://api.freecode.sh/x");
        assert!(claims["iat"].as_i64().unwrap() > 0);
        assert_eq!(claims["jti"].as_str().unwrap().len(), 32);
        assert_eq!(
            claims["ath"],
            URL_SAFE_NO_PAD.encode(Sha256::digest(token.as_bytes()))
        );

        let mut raw = vec![0x04];
        raw.extend(URL_SAFE_NO_PAD.decode(jwk["x"].as_str().unwrap()).unwrap());
        raw.extend(URL_SAFE_NO_PAD.decode(jwk["y"].as_str().unwrap()).unwrap());
        let key = VerifyingKey::from_sec1_bytes(&raw).unwrap();
        let signature = URL_SAFE_NO_PAD.decode(parts[2]).unwrap();
        let signature = Signature::from_slice(&signature).unwrap();
        key.verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &signature)
            .unwrap();
    }

    #[test]
    fn nonce_is_included_only_when_known() {
        let (private, _) = generate_key().unwrap();
        let target = "https://auth.freecode.sh/api/auth/oauth2/token";
        let plain = proof(&private, "POST", target, None, None).unwrap();
        assert!(
            decode(plain.split('.').nth(1).unwrap())
                .get("nonce")
                .is_none()
        );

        let cache = NonceCache::new();
        cache.set(target, "n-1");
        let proof = proof(&private, "POST", target, None, cache.get(target).as_deref()).unwrap();
        assert_eq!(decode(proof.split('.').nth(1).unwrap())["nonce"], "n-1");
        assert!(cache.get("https://other.test/x").is_none());
    }

    #[test]
    fn a_relative_target_is_rejected() {
        assert!(htu_of("/api/x").is_err());
        assert!(proof("{}", "POST", "https://x.test/a", None, None).is_err());
    }

    #[test]
    fn htu_preserves_explicit_port_and_rejects_userinfo() {
        assert_eq!(
            htu_of("http://127.0.0.1:8788/api/auth/oauth2/token?foo=1").unwrap(),
            "http://127.0.0.1:8788/api/auth/oauth2/token"
        );
        assert_eq!(
            htu_of("https://api.freecode.sh:8443/v1/messages").unwrap(),
            "https://api.freecode.sh:8443/v1/messages"
        );
        assert_eq!(
            htu_of("https://api.freecode.sh:443/v1/messages").unwrap(),
            "https://api.freecode.sh/v1/messages"
        );
        assert!(htu_of("https://user:pass@api.freecode.sh/v1/messages").is_err());
    }

    #[test]
    fn nonce_cache_isolates_different_ports_on_the_same_host() {
        let cache = NonceCache::new();
        cache.set("http://127.0.0.1:1001/api/auth", "n-1001");
        cache.set("http://127.0.0.1:1002/api/auth", "n-1002");
        assert_eq!(
            cache.get("http://127.0.0.1:1001/other").as_deref(),
            Some("n-1001")
        );
        assert_eq!(
            cache.get("http://127.0.0.1:1002/other").as_deref(),
            Some("n-1002")
        );
        assert!(cache.get("http://127.0.0.1:1003/other").is_none());
    }

    #[test]
    fn proof_rejects_non_p256_or_incomplete_jwk() {
        let (private, _) = generate_key().unwrap();
        let mut wrong_crv: Jwk = serde_json::from_str(&private).unwrap();
        wrong_crv.crv = "P-384".into();
        let err = proof(
            &serde_json::to_string(&wrong_crv).unwrap(),
            "POST",
            "https://api.freecode.sh/x",
            None,
            None,
        )
        .unwrap_err();
        assert_eq!(err.kind, Kind::Auth);

        let mut missing_xy: Jwk = serde_json::from_str(&private).unwrap();
        missing_xy.x.clear();
        let err = proof(
            &serde_json::to_string(&missing_xy).unwrap(),
            "POST",
            "https://api.freecode.sh/x",
            None,
            None,
        )
        .unwrap_err();
        assert_eq!(err.kind, Kind::Auth);
    }
}
