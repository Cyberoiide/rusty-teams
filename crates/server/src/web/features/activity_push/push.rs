//! Web push: the message is encrypted for one device (RFC 8291, `aes128gcm` of RFC 8188), signed
//! for its push service (VAPID, RFC 8292) and posted there (RFC 8030). Nothing here logs an
//! endpoint, a key or a payload.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;
use reqwest::Url;
use ring::aead::{AES_128_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::agreement::{ECDH_P256, EphemeralPrivateKey, UnparsedPublicKey, agree_ephemeral};
use ring::error::Unspecified;
use ring::hkdf::{HKDF_SHA256, KeyType, Salt};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use serde_json::json;
use teams_core::BoxFuture;

/// The push services of Safari, Firefox, Chrome and Edge. A message goes nowhere else.
const PUSH_HOSTS: [&str; 4] = [
    "push.apple.com",
    "push.services.mozilla.com",
    "fcm.googleapis.com",
    "notify.windows.com",
];
const MAX_ENDPOINT_BYTES: usize = 2048;
/// Who runs the sender, which Apple asks for: the project, not the person.
const CONTACT: &str = "https://github.com/danieldaeschle/rusty-teams";
/// At most a day by RFC 8292.
const TOKEN_SECONDS: i64 = 12 * 60 * 60;
/// How long a push service keeps a message for a phone without a network: long enough for a tunnel,
/// too short for a night of messages to arrive at once in the morning.
const KEEP_SECONDS: u32 = 30 * 60;
const TIMEOUT: Duration = Duration::from_secs(10);
/// One record holds everything; push services take no more than this in all.
const RECORD_BYTES: usize = 4096;
const PUBLIC_KEY_BYTES: usize = 65;
const SECRET_BYTES: usize = 16;
const SALT_BYTES: usize = 16;
const TAG_BYTES: usize = 16;
/// Salt, record size and key length, then the sender's key.
const HEADER_BYTES: usize = SALT_BYTES + 4 + 1 + PUBLIC_KEY_BYTES;

/// Where one browser takes its messages, and the keys only it can open them with.
#[derive(Clone, PartialEq, Eq)]
pub struct Target {
    pub endpoint: String,
    pub p256dh: Vec<u8>,
    pub auth: Vec<u8>,
}

/// What became of one POST.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Sent,
    /// The device took its subscription back.
    Gone,
    /// The service will not have it.
    Refused,
    /// Busy, broken, or no answer: it may have arrived.
    Unclear,
}

pub struct Request {
    pub url: String,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

/// Posts a request and gives the status, or `None` without an answer. The tests bring their own.
pub type Post = Arc<dyn Fn(Request) -> BoxFuture<'static, Option<u16>> + Send + Sync>;

/// True for an address of a known push service. It has to be written the way a browser writes it, so
/// no port, user name or odd spelling gets past the check of the parsed host.
pub fn trusted(endpoint: &str) -> bool {
    let Ok(url) = Url::parse(endpoint) else {
        return false;
    };
    endpoint.len() <= MAX_ENDPOINT_BYTES
        && url.as_str() == endpoint
        && url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && url.host_str().is_some_and(|host| {
            PUSH_HOSTS.iter().any(|known| {
                host.strip_suffix(known)
                    .is_some_and(|before| before.is_empty() || before.ends_with('.'))
            })
        })
}

impl Target {
    /// `None` when a message cannot go there: an unknown host, or keys that are none.
    pub fn new(endpoint: &str, p256dh: &str, auth: &str) -> Option<Target> {
        let target = Target {
            endpoint: endpoint.to_owned(),
            p256dh: URL_SAFE_NO_PAD.decode(p256dh.trim_end_matches('=')).ok()?,
            auth: URL_SAFE_NO_PAD.decode(auth.trim_end_matches('=')).ok()?,
        };
        let usable = trusted(endpoint) && encrypt(&target, b"").is_ok();
        usable.then_some(target)
    }
}

/// A new key that names this server to the push services, as PKCS #8.
pub fn new_key() -> Result<Vec<u8>, Unspecified> {
    let key = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())?;
    Ok(key.as_ref().to_vec())
}

fn key_pair(pkcs8: &[u8]) -> Result<EcdsaKeyPair, Unspecified> {
    EcdsaKeyPair::from_pkcs8(
        &ECDSA_P256_SHA256_FIXED_SIGNING,
        pkcs8,
        &SystemRandom::new(),
    )
    .map_err(|_| Unspecified)
}

/// The `applicationServerKey` of the page.
pub fn public_key(pkcs8: &[u8]) -> Result<String, Unspecified> {
    Ok(URL_SAFE_NO_PAD.encode(key_pair(pkcs8)?.public_key().as_ref()))
}

/// `Authorization` of RFC 8292: a token for the origin of `endpoint`, signed with `pkcs8`.
fn authorization(pkcs8: &[u8], endpoint: &str, now: i64) -> Result<String, Unspecified> {
    let key = key_pair(pkcs8)?;
    let origin = Url::parse(endpoint)
        .map_err(|_| Unspecified)?
        .origin()
        .ascii_serialization();
    let part = |value: serde_json::Value| URL_SAFE_NO_PAD.encode(value.to_string());
    let claims = json!({"aud": origin, "exp": now + TOKEN_SECONDS, "sub": CONTACT});
    let signed = format!(
        "{}.{}",
        part(json!({"typ": "JWT", "alg": "ES256"})),
        part(claims)
    );
    let signature = key.sign(&SystemRandom::new(), signed.as_bytes())?;
    Ok(format!(
        "vapid t={signed}.{}, k={}",
        URL_SAFE_NO_PAD.encode(signature),
        URL_SAFE_NO_PAD.encode(key.public_key().as_ref())
    ))
}

/// The length of what an HKDF gives, for `ring`.
struct Bytes(usize);

impl KeyType for Bytes {
    fn len(&self) -> usize {
        self.0
    }
}

fn derive<const N: usize>(
    salt: &[u8],
    secret: &[u8],
    info: &[&[u8]],
) -> Result<[u8; N], Unspecified> {
    let mut out = [0; N];
    Salt::new(HKDF_SHA256, salt)
        .extract(secret)
        .expand(info, Bytes(N))?
        .fill(&mut out)?;
    Ok(out)
}

fn encrypt(target: &Target, message: &[u8]) -> Result<Vec<u8>, Unspecified> {
    if target.p256dh.len() != PUBLIC_KEY_BYTES || target.auth.len() != SECRET_BYTES {
        return Err(Unspecified);
    }
    let random = SystemRandom::new();
    let own = EphemeralPrivateKey::generate(&ECDH_P256, &random)?;
    let own_public = own.compute_public_key()?;
    let mut salt = [0; SALT_BYTES];
    random.fill(&mut salt)?;
    let theirs = UnparsedPublicKey::new(&ECDH_P256, &target.p256dh);
    agree_ephemeral(own, &theirs, |shared| {
        seal(target, message, shared, own_public.as_ref(), salt)
    })?
}

/// RFC 8291, section 3.4, from the shared secret on.
fn seal(
    target: &Target,
    message: &[u8],
    shared: &[u8],
    own_public: &[u8],
    salt: [u8; SALT_BYTES],
) -> Result<Vec<u8>, Unspecified> {
    // One byte more marks the end of the last record.
    if HEADER_BYTES + message.len() + 1 + TAG_BYTES > RECORD_BYTES {
        return Err(Unspecified);
    }
    let secret: [u8; 32] = derive(
        &target.auth,
        shared,
        &[b"WebPush: info\0", &target.p256dh, own_public],
    )?;
    let key: [u8; 16] = derive(&salt, &secret, &[b"Content-Encoding: aes128gcm\0"])?;
    let nonce: [u8; 12] = derive(&salt, &secret, &[b"Content-Encoding: nonce\0"])?;
    let mut sealed = [message, &[2]].concat();
    LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &key)?).seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::empty(),
        &mut sealed,
    )?;
    let mut body = Vec::with_capacity(HEADER_BYTES + sealed.len());
    body.extend_from_slice(&salt);
    body.extend_from_slice(&(RECORD_BYTES as u32).to_be_bytes());
    body.push(PUBLIC_KEY_BYTES as u8);
    body.extend_from_slice(own_public);
    body.extend_from_slice(&sealed);
    Ok(body)
}

/// One POST of `message` to one device. `topic` names the message: a push service that still holds
/// an earlier try of it replaces that one.
pub async fn send(
    post: &Post,
    pkcs8: &[u8],
    target: &Target,
    message: &[u8],
    topic: &str,
) -> Outcome {
    // Checked again here: whatever is in the database, a message leaves for these hosts only.
    if !trusted(&target.endpoint) {
        return Outcome::Refused;
    }
    let signed = authorization(pkcs8, &target.endpoint, Utc::now().timestamp());
    let (Ok(authorization), Ok(body)) = (signed, encrypt(target, message)) else {
        return Outcome::Refused;
    };
    let status = post(Request {
        url: target.endpoint.clone(),
        headers: vec![
            ("authorization", authorization),
            ("content-encoding", "aes128gcm".to_owned()),
            ("content-type", "application/octet-stream".to_owned()),
            ("ttl", KEEP_SECONDS.to_string()),
            ("urgency", "high".to_owned()),
            ("topic", topic.to_owned()),
        ],
        body,
    })
    .await;
    match status {
        Some(200..=299) => Outcome::Sent,
        Some(404 | 410) => Outcome::Gone,
        None | Some(408 | 429 | 500..=599) => Outcome::Unclear,
        // Redirects too: none is followed.
        Some(_) => Outcome::Refused,
    }
}

fn client() -> Option<reqwest::Client> {
    session::ensure_crypto_provider();
    reqwest::Client::builder()
        .timeout(TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .https_only(true)
        .build()
        .ok()
}

/// The real thing. A client that cannot be made answers nothing, as if the network were down.
pub fn over_https() -> Post {
    let client = client();
    Arc::new(move |request| {
        let client = client.clone();
        Box::pin(async move {
            let mut post = client?.post(request.url).body(request.body);
            for (name, value) in request.headers {
                post = post.header(name, value);
            }
            // The error names the endpoint, so it goes nowhere.
            Some(post.send().await.ok()?.status().as_u16())
        })
    })
}

#[cfg(test)]
pub mod tests {
    use ring::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey as Verifier};

    use super::*;

    fn bytes(text: &str) -> Vec<u8> {
        URL_SAFE_NO_PAD.decode(text).unwrap()
    }

    /// The browser's side, for messages that a test wants to read.
    pub struct Browser {
        key: EphemeralPrivateKey,
        pub target: Target,
    }

    impl Browser {
        pub fn new(endpoint: &str) -> Browser {
            let random = SystemRandom::new();
            let key = EphemeralPrivateKey::generate(&ECDH_P256, &random).unwrap();
            let mut auth = vec![0; SECRET_BYTES];
            random.fill(&mut auth).unwrap();
            let target = Target {
                endpoint: endpoint.to_owned(),
                p256dh: key.compute_public_key().unwrap().as_ref().to_vec(),
                auth,
            };
            Browser { key, target }
        }

        /// Once only: `ring` uses such a key for one agreement.
        pub fn open(self, body: &[u8]) -> Vec<u8> {
            let (header, sealed) = body.split_at(HEADER_BYTES);
            let (salt, own_public) = (&header[..SALT_BYTES], &header[SALT_BYTES + 5..]);
            let sender = UnparsedPublicKey::new(&ECDH_P256, own_public);
            agree_ephemeral(self.key, &sender, |shared| {
                let info: [&[u8]; 3] = [b"WebPush: info\0", &self.target.p256dh, own_public];
                let secret: [u8; 32] = derive(&self.target.auth, shared, &info).unwrap();
                let key: [u8; 16] =
                    derive(salt, &secret, &[b"Content-Encoding: aes128gcm\0"]).unwrap();
                let nonce: [u8; 12] =
                    derive(salt, &secret, &[b"Content-Encoding: nonce\0"]).unwrap();
                let mut sealed = sealed.to_vec();
                let opened = LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &key).unwrap())
                    .open_in_place(
                        Nonce::assume_unique_for_key(nonce),
                        Aad::empty(),
                        &mut sealed,
                    )
                    .unwrap();
                assert_eq!(opened.last(), Some(&2));
                opened[..opened.len() - 1].to_vec()
            })
            .unwrap()
        }
    }

    /// RFC 8291, section 5 and appendix A.
    #[test]
    fn a_message_is_sealed_as_in_rfc_8291() {
        let target = Target {
            endpoint: String::new(),
            p256dh: bytes(
                "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4",
            ),
            auth: bytes("BTBZMqHH6r4Tts7J_aSIgg"),
        };
        let body = seal(
            &target,
            b"When I grow up, I want to be a watermelon",
            &bytes("kyrL1jIIOHEzg3sM2ZWRHDRB62YACZhhSlknJ672kSs"),
            &bytes(
                "BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8",
            ),
            bytes("DGv6ra1nlYgDCS1FRnbzlw").try_into().unwrap(),
        );
        assert_eq!(
            URL_SAFE_NO_PAD.encode(body.unwrap()),
            "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN"
        );
    }

    #[test]
    fn only_the_device_reads_its_message() {
        let browser = Browser::new("https://web.push.apple.com/abc");
        let one = encrypt(&browser.target, b"hello").unwrap();
        let two = encrypt(&browser.target, b"hello").unwrap();
        assert_ne!(one, two);
        assert!(!one.windows(5).any(|window| window == b"hello"));
        assert_eq!(browser.open(&one), b"hello");
    }

    #[test]
    fn what_does_not_fit_one_record_is_not_sent() {
        let target = Browser::new("https://web.push.apple.com/abc").target;
        let most = RECORD_BYTES - HEADER_BYTES - TAG_BYTES - 1;
        assert_eq!(
            encrypt(&target, &vec![b'x'; most]).unwrap().len(),
            RECORD_BYTES
        );
        assert!(encrypt(&target, &vec![b'x'; most + 1]).is_err());
    }

    #[test]
    fn messages_go_to_the_push_services_only() {
        for good in [
            "https://web.push.apple.com/QOx1",
            "https://updates.push.services.mozilla.com/wpush/v2/gAAA",
            "https://fcm.googleapis.com/fcm/send/abc:APA91_x-y",
            "https://wns2-par02p.notify.windows.com/w/?token=BQYA%3d%3d",
        ] {
            assert!(trusted(good), "{good}");
        }
        for bad in [
            "http://web.push.apple.com/QOx1",
            "https://push.apple.com.example.com/QOx1",
            "https://evilpush.apple.com/QOx1",
            "https://example.com/push.apple.com",
            "https://example.com/?https://web.push.apple.com/",
            "https://example.com#.push.apple.com",
            "https://web.push.apple.com/a#b",
            "https://web.push.apple.com:8443/QOx1",
            "https://web.push.apple.com:443/QOx1",
            "https://user@web.push.apple.com/QOx1",
            "https://@web.push.apple.com/QOx1",
            "https://web.push.apple.com@example.com/QOx1",
            "https://web.push.apple.com./QOx1",
            "https://WEB.push.apple.com/QOx1",
            "https:\\\\web.push.apple.com\\QOx1",
            " https://web.push.apple.com/QOx1",
            "https://googleapis.com/fcm/send/abc",
            "https://storage.googleapis.com/fcm/send/abc",
            "https://127.0.0.1/",
            "web.push.apple.com",
            "",
        ] {
            assert!(!trusted(bad), "{bad}");
        }
        let long = format!(
            "https://web.push.apple.com/{}",
            "a".repeat(MAX_ENDPOINT_BYTES)
        );
        assert!(!trusted(&long));
    }

    #[test]
    fn a_target_needs_real_keys() {
        let good = Browser::new("https://web.push.apple.com/abc").target;
        let key = URL_SAFE_NO_PAD.encode(&good.p256dh);
        let auth = URL_SAFE_NO_PAD.encode(&good.auth);
        assert!(Target::new(&good.endpoint, &key, &auth).is_some_and(|target| target == good));
        assert!(Target::new("https://example.com/abc", &key, &auth).is_none());
        assert!(Target::new(&good.endpoint, &key, "c2hvcnQ").is_none());
        // Not a point of the curve.
        let mut off = good.p256dh.clone();
        off[40] ^= 1;
        let off = URL_SAFE_NO_PAD.encode(off);
        assert!(Target::new(&good.endpoint, &off, &auth).is_none());
    }

    #[test]
    fn the_token_is_for_the_push_service_and_signed_with_the_key() {
        let pkcs8 = new_key().unwrap();
        let header = authorization(&pkcs8, "https://web.push.apple.com/secret-path", 1000).unwrap();
        let (token, key) = header
            .strip_prefix("vapid t=")
            .and_then(|rest| rest.split_once(", k="))
            .unwrap();
        assert_eq!(key, public_key(&pkcs8).unwrap());
        let (signed, signature) = token.rsplit_once('.').unwrap();
        Verifier::new(&ECDSA_P256_SHA256_FIXED, bytes(key))
            .verify(signed.as_bytes(), &bytes(signature))
            .unwrap();
        let claims = bytes(signed.split_once('.').unwrap().1);
        let claims: serde_json::Value = serde_json::from_slice(&claims).unwrap();
        assert_eq!(
            claims,
            json!({"aud": "https://web.push.apple.com", "exp": 1000 + TOKEN_SECONDS, "sub": CONTACT})
        );
    }

    #[tokio::test]
    async fn answers_say_whether_to_try_again() {
        let pkcs8 = new_key().unwrap();
        let target = Browser::new("https://web.push.apple.com/abc").target;
        for (status, outcome) in [
            (Some(201), Outcome::Sent),
            (Some(410), Outcome::Gone),
            (Some(404), Outcome::Gone),
            (Some(302), Outcome::Refused),
            (Some(403), Outcome::Refused),
            (Some(413), Outcome::Refused),
            (Some(429), Outcome::Unclear),
            (Some(503), Outcome::Unclear),
            (None, Outcome::Unclear),
        ] {
            let post: Post = Arc::new(move |_| Box::pin(async move { status }));
            let got = send(&post, &pkcs8, &target, b"{}", "topic").await;
            assert_eq!(got, outcome, "{status:?}");
        }
        // An address that got into the database some other way is not asked.
        let elsewhere = Target {
            endpoint: "https://example.com/abc".to_owned(),
            ..target
        };
        let post: Post = Arc::new(|_| panic!("posted"));
        let got = send(&post, &pkcs8, &elsewhere, b"{}", "topic").await;
        assert_eq!(got, Outcome::Refused);
    }

    /// The client can be made with this server's TLS, and takes no plain address.
    #[tokio::test]
    async fn the_real_client_speaks_https_only() {
        assert!(client().is_some());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let request = Request {
            url,
            headers: Vec::new(),
            body: Vec::new(),
        };
        assert_eq!(over_https()(request).await, None);
        let connected = tokio::time::timeout(Duration::from_millis(100), listener.accept()).await;
        assert!(connected.is_err());
    }
}
