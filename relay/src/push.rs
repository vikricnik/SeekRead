//! Wake pushes through APNs and FCM, as the design fixes them: iOS gets the fixed "New message"
//! alert (its notification extension does the fetching), Android an empty high-priority data
//! message, and both expire at once. A push token is used for one request, never logged or kept.

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use messenger_proto::{Platform, WakeTarget};
use serde::Deserialize;
use serde_json::json;

use crate::unix_now;

pub type Error = Box<dyn std::error::Error + Send + Sync>;

/// Sends each wake through the service its ticket names.
#[derive(Default)]
pub struct Pushers {
    pub apns: Option<Apns>,
    pub fcm: Option<Fcm>,
}

impl Pushers {
    pub async fn wake(&self, target: WakeTarget) -> Result<(), Error> {
        match target.platform {
            Platform::Apns => self.apns.as_ref().ok_or("APNs is not set up on this relay")?.wake(&target.token).await,
            Platform::Fcm => self.fcm.as_ref().ok_or("FCM is not set up on this relay")?.wake(&target.token).await,
            // Development clients: nothing to send, so a development relay prints it. A relay with
            // real push services ignores them: anyone can make a ticket, so the text is untrusted.
            Platform::Dev if self.apns.is_none() && self.fcm.is_none() => {
                println!("wake {}", target.token);
                Ok(())
            }
            Platform::Dev => Ok(()),
        }
    }
}

/// Apple takes a provider token for an hour and refuses new ones more often than every 20 minutes.
const APNS_TOKEN_AGE: Duration = Duration::from_secs(40 * 60);

pub struct Apns {
    http: reqwest::Client,
    server: String,
    key: EncodingKey,
    key_id: String,
    team_id: String,
    topic: String,
    token: Mutex<Option<(String, Instant)>>,
}

impl Apns {
    pub const PRODUCTION: &str = "https://api.push.apple.com";
    /// For apps Xcode builds for development.
    pub const SANDBOX: &str = "https://api.sandbox.push.apple.com";

    /// `p8` is the key file from the Apple Developer site; `topic` is the app's bundle ID.
    pub fn new(server: &str, p8: &[u8], key_id: &str, team_id: &str, topic: &str) -> Result<Self, Error> {
        Ok(Self {
            http: http()?,
            server: server.into(),
            key: EncodingKey::from_ec_pem(p8)?,
            key_id: key_id.into(),
            team_id: team_id.into(),
            topic: topic.into(),
            token: Mutex::new(None),
        })
    }

    pub async fn wake(&self, device: &str) -> Result<(), Error> {
        // Tickets come from clients: only a hex token goes into the URL.
        if device.is_empty() || !device.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("not an APNs device token".into());
        }
        let response = self
            .http
            .post(format!("{}/3/device/{device}", self.server))
            .bearer_auth(self.provider_token()?)
            .header("apns-topic", &self.topic)
            .header("apns-push-type", "alert")
            .header("apns-priority", "10")
            .header("apns-expiration", "0")
            .header("apns-collapse-id", "wake")
            .json(&json!({"aps": {"alert": {"body": "New message"}, "mutable-content": 1}}))
            .send()
            .await
            .map_err(|e| e.without_url())?; // the URL holds the device token
        if response.status().is_success() {
            return Ok(());
        }
        if response.status() == reqwest::StatusCode::FORBIDDEN {
            *self.token.lock().unwrap() = None; // e.g. ExpiredProviderToken: sign a new one next time
        }
        Err(failure("APNs", response, device).await)
    }

    fn provider_token(&self) -> Result<String, Error> {
        let mut cached = self.token.lock().unwrap();
        if let Some((token, made)) = cached.as_ref()
            && made.elapsed() < APNS_TOKEN_AGE
        {
            return Ok(token.clone());
        }
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(self.key_id.clone());
        let token = encode(&header, &json!({"iss": self.team_id, "iat": unix_now()}), &self.key)?;
        *cached = Some((token.clone(), Instant::now()));
        Ok(token)
    }
}

/// What sending needs from a Firebase service account key file.
#[derive(Deserialize)]
struct ServiceAccount {
    project_id: String,
    client_email: String,
    private_key: String,
    token_uri: String,
}

pub struct Fcm {
    http: reqwest::Client,
    send_url: String,
    token_url: String,
    client_email: String,
    key: EncodingKey,
    access: Mutex<Option<(String, Instant)>>,
}

impl Fcm {
    /// From the service account key file (Firebase console: Project settings, Service accounts).
    pub fn new(service_account: &str) -> Result<Self, Error> {
        let account: ServiceAccount = serde_json::from_str(service_account)?;
        Ok(Self {
            http: http()?,
            send_url: format!("https://fcm.googleapis.com/v1/projects/{}/messages:send", account.project_id),
            token_url: account.token_uri,
            client_email: account.client_email,
            key: EncodingKey::from_rsa_pem(account.private_key.as_bytes())?,
            access: Mutex::new(None),
        })
    }

    pub async fn wake(&self, device: &str) -> Result<(), Error> {
        let access = self.access_token().await?;
        let response = self
            .http
            .post(&self.send_url)
            .bearer_auth(access)
            .json(&json!({"message": {
                "token": device,
                "data": {"w": "1"},
                "android": {"priority": "HIGH", "ttl": "0s"},
            }}))
            .send()
            .await?;
        if response.status().is_success() {
            return Ok(());
        }
        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            *self.access.lock().unwrap() = None;
        }
        Err(failure("FCM", response, device).await)
    }

    /// An OAuth access token for FCM, from a JWT signed with the service account key.
    async fn access_token(&self) -> Result<String, Error> {
        let cached = self.access.lock().unwrap().clone();
        if let Some((token, until)) = cached
            && Instant::now() < until
        {
            return Ok(token);
        }
        let now = unix_now();
        let claims = json!({
            "iss": self.client_email,
            "scope": "https://www.googleapis.com/auth/firebase.messaging",
            "aud": self.token_url,
            "iat": now,
            "exp": now + 3600,
        });
        let assertion = encode(&Header::new(Algorithm::RS256), &claims, &self.key)?;
        #[derive(Deserialize)]
        struct Granted {
            access_token: String,
            expires_in: u64,
        }
        let granted: Granted = self
            .http
            .post(&self.token_url)
            .form(&[("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"), ("assertion", assertion.as_str())])
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        // Renewed a minute early, so it never runs out mid-request.
        let until = Instant::now() + Duration::from_secs(granted.expires_in.saturating_sub(60));
        *self.access.lock().unwrap() = Some((granted.access_token.clone(), until));
        Ok(granted.access_token)
    }
}

/// Apple and Google answer in well under a second; a stalled request mustn't pile up forever.
fn http() -> Result<reqwest::Client, Error> {
    Ok(reqwest::Client::builder().timeout(Duration::from_secs(10)).build()?)
}

/// The service's complaint, with the device token cut out in case it is echoed.
async fn failure(service: &str, response: reqwest::Response, device: &str) -> Error {
    let status = response.status();
    let body = response.text().await.unwrap_or_default().replace(device, "…");
    format!("{service} {status}: {body}").into()
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, sync::Arc};

    use jsonwebtoken::{DecodingKey, Validation, decode, decode_header};
    use serde_json::Value;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };

    use super::*;

    // Throwaway keys, made for these tests only.
    const APNS_KEY: &[u8] = include_bytes!("../testdata/apns-test.p8");
    const APNS_PUBLIC: &[u8] = include_bytes!("../testdata/apns-test.pub.pem");
    const FCM_KEY: &str = include_str!("../testdata/fcm-test.pem");
    const FCM_PUBLIC: &[u8] = include_bytes!("../testdata/fcm-test.pub.pem");
    const DEVICE: &str = "0a1b2c3d4e5f";

    struct Seen {
        path: String,
        headers: HashMap<String, String>,
        body: Vec<u8>,
    }
    type Log = Arc<Mutex<Vec<Seen>>>;
    type Reply = fn(&str) -> (u16, &'static str);

    /// A fake APNs or Google server: records every request and answers `reply(path)`.
    async fn fake_server(reply: Reply) -> (String, Log) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let log = Log::default();
        let seen = log.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(answer(stream, seen.clone(), reply));
            }
        });
        (url, log)
    }

    /// One HTTP/1.1 request per connection, which is all reqwest needs here.
    async fn answer(mut stream: TcpStream, log: Log, reply: Reply) {
        let (mut data, mut chunk) = (Vec::new(), [0u8; 4096]);
        let head_len = loop {
            let n = stream.read(&mut chunk).await.unwrap();
            if n == 0 {
                return;
            }
            data.extend_from_slice(&chunk[..n]);
            if let Some(i) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                break i + 4;
            }
        };
        let head = String::from_utf8_lossy(&data[..head_len]).into_owned();
        let mut lines = head.lines();
        let path = lines.next().unwrap().split(' ').nth(1).unwrap().to_string();
        let headers: HashMap<String, String> = lines
            .filter_map(|line| line.split_once(": "))
            .map(|(name, value)| (name.to_ascii_lowercase(), value.to_string()))
            .collect();
        let length: usize = headers.get("content-length").map_or(0, |v| v.parse().unwrap());
        while data.len() < head_len + length {
            let n = stream.read(&mut chunk).await.unwrap();
            if n == 0 {
                break;
            }
            data.extend_from_slice(&chunk[..n]);
        }
        let body = data[head_len..head_len + length].to_vec();
        let (status, text) = reply(&path);
        log.lock().unwrap().push(Seen { path, headers, body });
        let response = format!(
            "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
            text.len()
        );
        stream.write_all(response.as_bytes()).await.unwrap();
    }

    fn apns(server: &str) -> Apns {
        Apns::new(server, APNS_KEY, "KEY123", "TEAM123", "com.example.messenger").unwrap()
    }

    #[tokio::test]
    async fn apns_wake_is_the_designed_empty_alert() {
        let (url, log) = fake_server(|_| (200, "")).await;
        let apns = apns(&url);
        apns.wake(DEVICE).await.unwrap();
        apns.wake(DEVICE).await.unwrap();

        let seen = log.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].path, format!("/3/device/{DEVICE}"));
        for (name, value) in [
            ("apns-topic", "com.example.messenger"),
            ("apns-push-type", "alert"),
            ("apns-priority", "10"),
            ("apns-expiration", "0"),
            ("apns-collapse-id", "wake"),
        ] {
            assert_eq!(seen[0].headers[name], value, "{name}");
        }
        let body: Value = serde_json::from_slice(&seen[0].body).unwrap();
        assert_eq!(body, json!({"aps": {"alert": {"body": "New message"}, "mutable-content": 1}}));

        let token = seen[0].headers["authorization"].strip_prefix("Bearer ").unwrap();
        assert_eq!(decode_header(token).unwrap().kid.as_deref(), Some("KEY123"));
        let mut validation = Validation::new(Algorithm::ES256);
        validation.required_spec_claims.clear(); // APNs tokens have iss and iat, no exp
        validation.validate_exp = false;
        let claims = decode::<Value>(token, &DecodingKey::from_ec_pem(APNS_PUBLIC).unwrap(), &validation).unwrap();
        assert_eq!(claims.claims["iss"], "TEAM123");
        assert_eq!(seen[1].headers["authorization"], seen[0].headers["authorization"], "token reused");
    }

    #[tokio::test]
    async fn apns_failures_never_show_the_token() {
        let (url, _) = fake_server(|_| (400, r#"{"reason":"BadDeviceToken"}"#)).await;
        let error = apns(&url).wake(DEVICE).await.unwrap_err().to_string();
        assert!(error.contains("BadDeviceToken") && !error.contains(DEVICE), "{error}");
        // Nobody listening: reqwest's own error would name the URL, which holds the token.
        let error = apns("http://127.0.0.1:9").wake(DEVICE).await.unwrap_err().to_string();
        assert!(!error.contains(DEVICE), "{error}");
        assert!(apns(&url).wake("../../x").await.is_err(), "only hex tokens go into the URL");
    }

    #[tokio::test]
    async fn fcm_wake_is_the_designed_empty_data_message() {
        let (url, log) = fake_server(|path| match path {
            "/token" => (200, r#"{"access_token":"ya29.fake","expires_in":3600,"token_type":"Bearer"}"#),
            _ => (200, r#"{"name":"projects/demo/messages/1"}"#),
        })
        .await;
        let account = json!({
            "project_id": "demo",
            "client_email": "relay@demo.iam.gserviceaccount.com",
            "private_key": FCM_KEY,
            "token_uri": format!("{url}/token"),
        });
        let mut fcm = Fcm::new(&account.to_string()).unwrap();
        assert_eq!(fcm.send_url, "https://fcm.googleapis.com/v1/projects/demo/messages:send");
        fcm.send_url = format!("{url}/v1/projects/demo/messages:send");
        fcm.wake("fcm-token").await.unwrap();
        fcm.wake("fcm-token").await.unwrap();

        let seen = log.lock().unwrap();
        let paths: Vec<&str> = seen.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(paths, ["/token", "/v1/projects/demo/messages:send", "/v1/projects/demo/messages:send"]);

        let form = String::from_utf8(seen[0].body.clone()).unwrap();
        assert!(form.contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer"), "{form}");
        let assertion = form.split('&').find_map(|pair| pair.strip_prefix("assertion=")).unwrap();
        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_audience(&[format!("{url}/token")]);
        let claims = decode::<Value>(assertion, &DecodingKey::from_rsa_pem(FCM_PUBLIC).unwrap(), &validation).unwrap();
        assert_eq!(claims.claims["iss"], "relay@demo.iam.gserviceaccount.com");
        assert_eq!(claims.claims["scope"], "https://www.googleapis.com/auth/firebase.messaging");

        assert_eq!(seen[1].headers["authorization"], "Bearer ya29.fake");
        let body: Value = serde_json::from_slice(&seen[1].body).unwrap();
        let designed = json!({"message": {"token": "fcm-token", "data": {"w": "1"}, "android": {"priority": "HIGH", "ttl": "0s"}}});
        assert_eq!(body, designed);
    }

    #[tokio::test]
    async fn a_relay_without_a_service_refuses_its_wakes() {
        let target = WakeTarget { platform: Platform::Apns, token: DEVICE.into() };
        assert!(Pushers::default().wake(target).await.is_err());
    }
}
