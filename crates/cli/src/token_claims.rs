use base64::Engine;
use session::{App, Scope, Session};

use crate::BoxedResult;

const DEFAULT_SCOPES: [&str; 4] = [
    "https://graph.microsoft.com/Mail.Read",
    "https://graph.microsoft.com/Mail.ReadWrite",
    "https://outlook.office.com/Mail.Read",
    "https://graph.microsoft.com/Calendars.Read",
];

/// The `aud` and `scp` claims of a JWT. Reads nothing else from the payload.
pub fn claim_names(jwt: &str) -> Result<(String, String), String> {
    let mut parts = jwt.split('.');
    let (Some(_), Some(payload), Some(_), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err("not a JWT: expected three dot-separated parts".to_owned());
    };
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .map_err(|error| format!("payload is not base64url: {error}"))?;
    let claims: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|error| format!("payload is not JSON: {error}"))?;
    let aud = claims
        .get("aud")
        .and_then(|value| value.as_str())
        .ok_or("no aud claim")?
        .to_owned();
    let scp = claims
        .get("scp")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .to_owned();
    Ok((aud, scp))
}

/// Ask Teams' tab for each scope and print what it granted. Never prints a token.
pub async fn run(session: &Session, scopes: Vec<String>) -> BoxedResult<()> {
    let scopes = if scopes.is_empty() {
        DEFAULT_SCOPES.map(str::to_owned).to_vec()
    } else {
        scopes
    };
    for scope in scopes {
        let Some((resource, name)) = scope.rsplit_once('/') else {
            println!("{scope}  refused: expected <resource>/<name>");
            continue;
        };
        let requested = Scope::new(resource.to_owned(), name.to_owned());
        match session.access_token(App::Teams, &requested, false).await {
            Ok(token) => match claim_names(&token) {
                Ok((aud, scp)) => println!("{scope}  aud={aud}  scp={scp}"),
                Err(error) => println!("{scope}  refused: unreadable token: {error}"),
            },
            Err(error) => println!("{scope}  refused: {error}"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use base64::Engine;

    use super::*;

    #[test]
    fn reads_aud_and_scp_only() {
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
            r#"{"aud":"https://graph.microsoft.com","scp":"Mail.Read User.Read","upn":"x@y"}"#,
        );
        let jwt = format!("e30.{payload}.sig");
        assert_eq!(
            claim_names(&jwt).unwrap(),
            (
                "https://graph.microsoft.com".into(),
                "Mail.Read User.Read".into()
            )
        );
    }

    #[test]
    fn rejects_non_jwt() {
        assert!(claim_names("nope").is_err());
    }
}
